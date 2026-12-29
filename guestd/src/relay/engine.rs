//! One lock covers TUN admission, peer receipts, transmission, and hold
//! state. No blocking I/O, await point or RPC crosses a packet transition.
use std::collections::{BTreeMap, VecDeque};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use cut_proto::channel::{Arrival, Link, MTU, Prefix, Result, ipv6};
use cut_proto::member::{Book, FenceRequest, HoldAnswer, Receipt, RelayStats};

pub const PORT: u16 = 42066;
pub const MAX_PACKETS: usize = 16_384;
pub const HEADER: usize = 68;
const WINDOW: u64 = 96;
const RETRY: Duration = Duration::from_millis(35);
const MAGIC: &[u8] = b"CUT1";

#[test]
fn damaged_local_tail_fails_before_opening() {
    let a = Ipv4Addr::new(10, 200, 0, 1);
    let b = Ipv4Addr::new(10, 200, 0, 2);
    let mut e = Engine::new(a, 10, &[(b, Ipv4Addr::LOCALHOST)].into()).unwrap();
    e.book = Some(Book::default());
    let mut packet = vec![0u8; 21];
    packet[0] = 0x45;
    packet[3] = 21;
    packet[12..16].copy_from_slice(&a.octets());
    packet[16..20].copy_from_slice(&b.octets());
    e.admit(&packet).unwrap();
    let mut lost = e.clone();
    lost.tail.clear();
    e.tail[0].1[20] ^= 1;
    assert!(e.open().is_err() && e.held);
    assert!(lost.open().is_err() && lost.held);
}

/// Ignore unrelated IP traffic. A virtual peer has a stable v4/v6 pair,
/// and a transient real v4 address used only on the outside of the tunnel.
fn endpoints(bytes: &[u8]) -> Option<(Ipv4Addr, Ipv4Addr)> {
    let v4 = |b: &[u8]| Some(Ipv4Addr::from(<[u8; 4]>::try_from(b).ok()?));
    let v6 = |b: &[u8]| {
        let v = v4(&b[12..])?;
        (Ipv6Addr::from(<[u8; 16]>::try_from(b).ok()?) == ipv6(v)).then_some(v)
    };
    let len = |i| usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
    match *bytes.first()? >> 4 {
        4 if bytes.len() >= 20
            && len(2) == bytes.len()
            && bytes[0] & 15 >= 5
            && usize::from(bytes[0] & 15) * 4 <= bytes.len() =>
        {
            Some((v4(&bytes[12..16])?, v4(&bytes[16..20])?))
        }
        6 if bytes.len() >= 40 && len(4) + 40 == bytes.len() => {
            Some((v6(&bytes[8..24])?, v6(&bytes[24..40])?))
        }
        _ => None,
    }
}

fn encode(dst: &mut [u8], epoch: u128, seq: u64, ack: Prefix, data: &[u8]) -> usize {
    dst[..4].copy_from_slice(MAGIC);
    dst[4..20].copy_from_slice(&epoch.to_be_bytes());
    dst[20..28].copy_from_slice(&seq.to_be_bytes());
    dst[28..36].copy_from_slice(&ack.seq.to_be_bytes());
    dst[36..HEADER].copy_from_slice(&ack.hash);
    dst[HEADER..HEADER + data.len()].copy_from_slice(data);
    HEADER + data.len()
}

fn decode(bytes: &[u8], epoch: u128) -> Option<(u64, Prefix, &[u8])> {
    if !(HEADER..=HEADER + MTU).contains(&bytes.len())
        || &bytes[..4] != MAGIC
        || bytes[4..20] != epoch.to_be_bytes()
    {
        return None;
    }
    let seq = u64::from_be_bytes(bytes[20..28].try_into().ok()?);
    if (seq == 0) != (bytes.len() == HEADER) {
        return None;
    }
    Some((
        seq,
        Prefix {
            seq: u64::from_be_bytes(bytes[28..36].try_into().ok()?),
            hash: bytes[36..HEADER].try_into().ok()?,
        },
        &bytes[HEADER..],
    ))
}

#[derive(Clone)]
struct Peer {
    real: Ipv4Addr,
    link: Link,
    next: u64,
    retry: Option<Instant>,
    owe_ack: bool,
    replay_through: u64,
    replayed: u64,
}

impl Peer {
    fn new(real: Ipv4Addr) -> Self {
        Self {
            real,
            link: Link::default(),
            next: 1,
            retry: None,
            owe_ack: false,
            replay_through: 0,
            replayed: 0,
        }
    }
    fn restart(&mut self) {
        self.next = self.link.base() + 1;
        self.replay_through = self.link.end();
        self.replayed = self.link.base();
        self.retry = None;
        self.owe_ack = true;
    }
    fn flush(
        &mut self,
        epoch: u128,
        stats: &mut RelayStats,
        now: Instant,
        send: &mut impl FnMut(Ipv4Addr, &[u8]) -> bool,
    ) {
        if self.retry.is_some_and(|at| at <= now) {
            self.next = self.link.base() + 1;
            self.retry = None;
        }
        self.next = self.next.max(self.link.base() + 1);
        let mut packet = [0u8; HEADER + MTU];
        let last = self.link.end().min(self.link.base().saturating_add(WINDOW));
        // Do not starve other links, the receiver, or the control plane.
        for _ in 0..32 {
            let seq = self.next;
            if seq > last {
                break;
            }
            let Some(bytes) = self.link.packet(seq) else {
                stats.failure = "outgoing journal has a gap".into();
                return;
            };
            let n = encode(&mut packet, epoch, seq, self.link.prefix(), bytes);
            if !send(self.real, &packet[..n]) {
                return;
            }
            if seq <= self.link.transmitted() {
                stats.retries += 1;
            }
            if self.link.sent(seq).is_err() {
                stats.failure = "unexpected send frontier".into();
                return;
            }
            if seq > self.replayed && seq <= self.replay_through {
                self.replayed = seq;
                stats.replayed += 1;
            }
            self.next += 1;
            self.owe_ack = false;
            self.retry.get_or_insert(now + RETRY);
        }
        if self.owe_ack {
            let n = encode(&mut packet, epoch, 0, self.link.prefix(), &[]);
            self.owe_ack = !send(self.real, &packet[..n]);
        }
    }
}

#[derive(Clone)]
pub struct Engine {
    local: Ipv4Addr,
    epoch: u128,
    peers: BTreeMap<Ipv4Addr, Peer>,
    by_real: BTreeMap<Ipv4Addr, Ipv4Addr>,
    pub held: bool,
    // After Fence, local sends can still enter the guest. These frames
    // belong to the sender's later local state, outside the sealed prefix.
    tail: VecDeque<(Ipv4Addr, Vec<u8>)>,
    tail_digest: [u8; 32],
    pub book: Option<Book>,
    pub stats: RelayStats,
}

impl Engine {
    pub fn new(local: Ipv4Addr, epoch: u128, peers: &BTreeMap<Ipv4Addr, Ipv4Addr>) -> Result<Self> {
        let mut e = Self {
            local,
            epoch,
            peers: peers.iter().map(|(k, v)| (*k, Peer::new(*v))).collect(),
            by_real: BTreeMap::new(),
            held: true,
            tail: VecDeque::new(),
            tail_digest: [0; 32],
            book: None,
            stats: RelayStats::default(),
        };
        e.remap(epoch, peers)?;
        Ok(e)
    }

    pub fn remap(&mut self, epoch: u128, peers: &BTreeMap<Ipv4Addr, Ipv4Addr>) -> Result<()> {
        let by_real: BTreeMap<_, _> = peers.iter().map(|(k, v)| (*v, *k)).collect();
        if !self.held
            || by_real.len() != peers.len()
            || peers.contains_key(&self.local)
            || self.peers.keys().ne(peers.keys())
        {
            return Err("wrong membership or live remap");
        }
        for (vip, peer) in &mut self.peers {
            peer.real = peers[vip];
        }
        self.epoch = epoch;
        self.by_real = by_real;
        self.stats.epoch = format!("{epoch:032x}");
        Ok(())
    }

    pub fn queued(&self) -> usize {
        self.tail.len()
            + self
                .peers
                .values()
                .map(|p| p.link.retained())
                .sum::<usize>()
    }
    pub fn can_read(&self) -> bool {
        self.queued() < MAX_PACKETS
    }
    pub fn busy(&self) -> bool {
        !self.held
            && self
                .peers
                .values()
                .any(|p| p.link.retained() > 0 || p.owe_ack)
    }
    pub fn reject(&mut self) {
        self.stats.rejected += 1;
    }
    pub fn record_failure(&mut self, reason: &str) {
        if self.stats.failure.is_empty() {
            self.stats.failure = reason.into();
        }
    }
    pub fn healthy(&self) -> Result<()> {
        let mut digest = [0; 32];
        for (dst, frame) in &self.tail {
            digest = Self::extend_tail(&digest, *dst, frame);
        }
        if digest != self.tail_digest {
            return Err("local tail damaged");
        }
        if self.stats.failure.is_empty() && self.stats.tun_drops == 0 {
            Ok(())
        } else {
            Err("packet relay reported a fault or TUN drop")
        }
    }
    pub fn report(&self) -> RelayStats {
        let mut s = self.stats.clone();
        s.pending = self.queued() as u64;
        s.queued = self.tail.len() as u64;
        s.tail_digest = self.tail_digest.to_vec();
        s
    }

    fn extend_tail(previous: &[u8; 32], dst: Ipv4Addr, bytes: &[u8]) -> [u8; 32] {
        cut_proto::channel::digest(&[b"cut-v1-tail", previous, &dst.octets(), bytes])
    }

    pub fn admit(&mut self, bytes: &[u8]) -> Result<()> {
        let Some((src, dst)) = endpoints(bytes) else {
            self.reject();
            return Ok(());
        };
        if src != self.local || !self.peers.contains_key(&dst) {
            self.reject();
            return Ok(());
        }
        if !self.can_read() {
            return Err("journal capacity exceeded");
        }
        if self.book.is_some() {
            self.tail_digest = Self::extend_tail(&self.tail_digest, dst, bytes);
            self.tail.push_back((dst, bytes.to_vec()));
        } else {
            self.peers
                .get_mut(&dst)
                .ok_or("unknown peer")?
                .link
                .push(bytes)?;
        }
        Ok(())
    }

    pub fn receive(
        &mut self,
        real: Ipv4Addr,
        bytes: &[u8],
        inject: impl FnOnce(&[u8]) -> Result<()>,
    ) -> Result<()> {
        // Envelopes already in the outer socket at capture can be replayed by
        // the OS. They must change neither the journal nor the IP stack.
        if self.held {
            return Ok(());
        }
        let Some(&vip) = self.by_real.get(&real) else {
            self.reject();
            return Ok(());
        };
        let Some((seq, ack, body)) = decode(bytes, self.epoch) else {
            self.reject();
            return Ok(());
        };
        if seq != 0 && endpoints(body) != Some((vip, self.local)) {
            self.reject();
            return Ok(());
        }
        let peer = self.peers.get_mut(&vip).ok_or("bad address table")?;
        if peer.link.acknowledge(ack)? > 0 {
            peer.retry = (peer.link.retained() > 0).then(|| Instant::now() + RETRY);
        }
        if seq > 0 {
            match peer.link.accept(seq, body, || inject(body))? {
                Arrival::New => self.stats.delivered += 1,
                Arrival::Gap => self.stats.out_of_order += 1,
                Arrival::Duplicate => self.stats.duplicates += 1,
            }
            peer.owe_ack = true;
        }
        Ok(())
    }

    pub fn flush(&mut self, mut send: impl FnMut(Ipv4Addr, &[u8]) -> bool) {
        if self.held {
            return;
        }
        let now = Instant::now();
        for peer in self.peers.values_mut() {
            peer.flush(self.epoch, &mut self.stats, now, &mut send);
        }
    }

    pub fn freeze(&mut self) -> Result<HoldAnswer> {
        self.healthy()?;
        self.held = true;
        Ok(HoldAnswer {
            receipts: self
                .peers
                .iter()
                .map(|(ip, p)| p.link.receipt(ip.to_string()))
                .collect(),
            epoch: self.stats.epoch.clone(),
            member: self.local.to_string(),
        })
    }

    pub fn fence(&mut self, req: &FenceRequest) -> Result<Book> {
        if !self.held || req.epoch != self.stats.epoch {
            return Err("wrong network at fence");
        }
        let b = self.build(req)?;
        if let Some(old) = &self.book
            && *old != b
        {
            return Err("attempt to change a frozen record");
        }
        self.book = Some(b.clone());
        Ok(b)
    }

    fn build(&self, req: &FenceRequest) -> Result<Book> {
        self.healthy()?;
        if req.receipts.len() != self.peers.len() {
            return Err("missing receipt");
        }
        let mut edges = vec![];
        for (ip, peer) in &self.peers {
            let remote = req
                .receipts
                .iter()
                .find(|r| r.peer == ip.to_string())
                .ok_or("missing peer")?;
            edges.push(peer.link.edge(remote)?);
        }
        edges.sort_by(|a, b| a.peer.cmp(&b.peer));
        Ok(Book {
            epoch: req.epoch.clone(),
            holder: req.holder.clone(),
            member: self.local.to_string(),
            edges,
        })
    }

    pub fn check_image(&self, holder: &str) -> Result<Book> {
        let old = self.book.as_ref().ok_or("no frozen book in point")?;
        if !self.held || old.holder != holder || old.epoch != self.stats.epoch {
            return Err("image not frozen by this cut");
        }
        let receipts = old
            .edges
            .iter()
            .map(|e| Receipt {
                peer: e.peer.clone(),
                received: e.received_by_peer,
                digest: e.at_peer.clone(),
            })
            .collect();
        let fresh = self.build(&FenceRequest {
            holder: holder.into(),
            epoch: old.epoch.clone(),
            receipts,
        })?;
        if &fresh != old {
            return Err("in-memory channel does not match its seal");
        }
        Ok(fresh)
    }

    pub fn open(&mut self) -> Result<()> {
        self.healthy()?;
        self.resume_source()
    }

    /// An aborted capture must release its source even when it cannot
    /// certify delivery. The fault stays latched for all future holds.
    pub fn resume_source(&mut self) -> Result<()> {
        if !self.held {
            return Err("relay already open");
        }
        self.book = None;
        while let Some((dst, bytes)) = self.tail.pop_front() {
            self.peers
                .get_mut(&dst)
                .ok_or("peer disappeared")?
                .link
                .push(&bytes)?;
        }
        self.tail_digest = [0; 32];
        for p in self.peers.values_mut() {
            p.restart();
        }
        self.held = false;
        Ok(())
    }
}
