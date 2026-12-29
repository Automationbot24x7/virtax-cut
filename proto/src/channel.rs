//! Per-direction packet journals. Input is a complete IP packet, without
//! the real-address envelope. The sender keeps every unacknowledged byte.
//! A cumulative receipt means the peer injected the prefix into TUN.
use std::collections::{BTreeMap, VecDeque};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use ring::digest::{Context, SHA256};

use crate::member::{Book, Edge, Receipt};

#[cfg(test)]
mod tests;

pub const MTU: usize = 1280;
pub const MAX_MEMBERS: usize = 32;
pub const EMPTY: [u8; 32] = [0; 32];
pub type Result<T> = std::result::Result<T, &'static str>;

/// IPv4 member numbering is preserved in the low 32 bits of the IPv6 ULA.
pub fn ipv6(v4: Ipv4Addr) -> Ipv6Addr {
    let [a, b, c, d] = v4.octets();
    Ipv6Addr::new(
        0xfdca,
        0x7554,
        0,
        0,
        0,
        0,
        u16::from_be_bytes([a, b]),
        u16::from_be_bytes([c, d]),
    )
}

pub fn identity(s: &str) -> Result<u128> {
    if s.len() != 32 || !s.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return Err("expected a 128-bit epoch");
    }
    u128::from_str_radix(s, 16).map_err(|_| "invalid epoch")
}

/// Domain separation and explicit lengths make the transcript independent
/// of the transport's packetization. The trust model excludes hostile peers.
pub fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Context::new(&SHA256);
    for part in parts {
        h.update(&(part.len() as u64).to_be_bytes());
        h.update(part);
    }
    h.finish().as_ref().try_into().unwrap()
}

fn extend(previous: &[u8; 32], seq: u64, packet: &[u8]) -> [u8; 32] {
    digest(&[b"cut-v1-packet", previous, &seq.to_be_bytes(), packet])
}

#[derive(Clone, Debug)]
struct Frame {
    body: Vec<u8>,
    after: [u8; 32],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Prefix {
    pub seq: u64,
    pub hash: [u8; 32],
}

impl Prefix {
    fn next(self, bytes: &[u8]) -> Result<Self> {
        let seq = self.seq.checked_add(1).ok_or("sequence number exhausted")?;
        Ok(Self {
            seq,
            hash: extend(&self.hash, seq, bytes),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    Duplicate,
    Gap,
    New,
}

/// There is one duplex link for each peer. Mutable access is serialized
/// across the TUN write and the frontier update, including during a hold.
#[derive(Clone, Debug, Default)]
pub struct Link {
    trimmed: Prefix,
    transmitted: u64,
    issued: Prefix,
    frames: VecDeque<Frame>,
    received: Prefix,
}

impl Link {
    pub fn retained(&self) -> usize {
        self.frames.len()
    }
    pub fn base(&self) -> u64 {
        self.trimmed.seq
    }
    pub fn end(&self) -> u64 {
        self.issued.seq
    }
    pub fn transmitted(&self) -> u64 {
        self.transmitted
    }
    pub fn prefix(&self) -> Prefix {
        self.received
    }

    pub fn receipt(&self, peer: String) -> Receipt {
        Receipt {
            peer,
            received: self.received.seq,
            digest: self.received.hash.to_vec(),
        }
    }

    pub fn push(&mut self, packet: &[u8]) -> Result<u64> {
        if packet.is_empty() || packet.len() > MTU {
            return Err("invalid IP packet length");
        }
        self.issued = self.issued.next(packet)?;
        self.frames.push_back(Frame {
            body: packet.to_vec(),
            after: self.issued.hash,
        });
        Ok(self.issued.seq)
    }

    pub fn packet(&self, seq: u64) -> Option<&[u8]> {
        let offset = seq.checked_sub(self.trimmed.seq)?.checked_sub(1)?;
        Some(&self.frames.get(usize::try_from(offset).ok()?)?.body)
    }

    /// Advance only after the outer datagram has been accepted by the OS.
    pub fn sent(&mut self, seq: u64) -> Result<()> {
        if seq > self.transmitted.saturating_add(1) || seq > self.issued.seq || seq <= self.base() {
            return Err("transmission skipped or exceeded the retained interval");
        }
        self.transmitted = self.transmitted.max(seq);
        Ok(())
    }

    /// Delayed receipts can be stale. A receipt for a packet that has
    /// never left the sender, or for different bytes, is a hard failure.
    pub fn acknowledge(&mut self, ack: Prefix) -> Result<usize> {
        if ack.seq < self.trimmed.seq {
            return Ok(0);
        }
        if ack.seq > self.transmitted {
            return Err("peer acknowledged an unsent frame");
        }
        let n = usize::try_from(ack.seq - self.trimmed.seq).map_err(|_| "invalid receipt")?;
        let hash = if n == 0 {
            self.trimmed.hash
        } else {
            self.frames
                .get(n - 1)
                .ok_or("missing retained frame")?
                .after
        };
        if hash != ack.hash {
            return Err("receipt digest disagrees with retained prefix");
        }
        self.frames.drain(..n);
        self.trimmed = ack;
        Ok(n)
    }

    /// A failed or partial TUN write produces no receipt. Reordered traffic
    /// is retried from the first missing sequence, never injected out of order.
    pub fn accept(
        &mut self,
        seq: u64,
        bytes: &[u8],
        inject: impl FnOnce() -> Result<()>,
    ) -> Result<Arrival> {
        if seq <= self.received.seq {
            return Ok(Arrival::Duplicate);
        }
        if seq != self.received.seq + 1 {
            return Ok(Arrival::Gap);
        }
        let next = self.received.next(bytes)?;
        inject()?;
        self.received = next;
        Ok(Arrival::New)
    }

    /// Recompute the *bytes* of every retained frame, both when sealing and
    /// in restored memory. A cached endpoint digest alone cannot prove that
    /// the intervening data is still there.
    pub fn edge(&self, peer: &Receipt) -> Result<Edge> {
        if !(self.trimmed.seq <= peer.received
            && peer.received <= self.transmitted
            && self.transmitted <= self.issued.seq)
        {
            return Err("inconsistent sender and receiver sequence numbers");
        }
        let mut pos = self.trimmed;
        let mut at_peer = pos.hash;
        for frame in &self.frames {
            pos = pos.next(&frame.body)?;
            if pos.hash != frame.after {
                return Err("retained frame digest mismatch");
            }
            if pos.seq == peer.received {
                at_peer = pos.hash;
            }
        }
        if pos != self.issued {
            return Err("incomplete retained interval");
        }
        if at_peer.as_slice() != peer.digest {
            return Err("different sender and receiver prefixes");
        }
        Ok(Edge {
            peer: peer.peer.clone(),
            trimmed: self.trimmed.seq,
            received_by_peer: peer.received,
            transmitted: self.transmitted,
            issued: self.issued.seq,
            trimmed_digest: self.trimmed.hash.to_vec(),
            at_peer: at_peer.to_vec(),
            issued_digest: self.issued.hash.to_vec(),
            received: self.received.seq,
            received_digest: self.received.hash.to_vec(),
        })
    }
}

pub fn verify(books: &[Book], owner: &str) -> Result<()> {
    identity(owner)?;
    let Some(first) = books.first() else {
        return Err("empty group");
    };
    if books.len() > MAX_MEMBERS {
        return Err("too many channel members");
    }
    identity(&first.epoch)?;
    let by_ip: BTreeMap<_, _> = books.iter().map(|b| (&b.member, b)).collect();
    if by_ip.len() != books.len() {
        return Err("repeated member");
    }
    for b in books {
        if b.holder != owner || b.epoch != first.epoch || b.epoch == owner {
            return Err("mixed capture owners or network epochs");
        }
        if Ipv4Addr::from_str(&b.member).is_err() || b.edges.len() + 1 != books.len() {
            return Err("incomplete member");
        }
        let mut prev = None;
        for e in &b.edges {
            if e.peer == b.member || prev.is_some_and(|last| last >= &e.peer) {
                return Err("self, duplicate or unsorted edge");
            }
            prev = Some(&e.peer);
            let other = by_ip.get(&e.peer).ok_or("edge outside group")?;
            let inverse = other
                .edges
                .iter()
                .find(|r| r.peer == b.member)
                .ok_or("missing inverse edge")?;
            if !(e.trimmed <= e.received_by_peer
                && e.received_by_peer <= e.transmitted
                && e.transmitted <= e.issued
                && e.received_by_peer == inverse.received
                && e.at_peer == inverse.received_digest)
            {
                return Err("the two ends of a link disagree");
            }
            for (seq, hash) in [
                (e.trimmed, &e.trimmed_digest),
                (e.received_by_peer, &e.at_peer),
                (e.issued, &e.issued_digest),
                (e.received, &e.received_digest),
            ] {
                if hash.len() != EMPTY.len() || (seq == 0) != (hash.as_slice() == EMPTY) {
                    return Err("invalid prefix digest");
                }
            }
            if (e.trimmed == e.received_by_peer && e.trimmed_digest != e.at_peer)
                || (e.issued == e.received_by_peer && e.issued_digest != e.at_peer)
            {
                return Err("equal frontiers have different digests");
            }
        }
    }
    Ok(())
}
