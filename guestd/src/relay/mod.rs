//! A TUN file descriptor, one real UDP socket, and the journals all live
//! inside this guest. They survive a point together. A restarted service
//! cannot recreate the journals and must never answer for the old process.
mod engine;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use cut_proto::channel::{self, MTU};
use cut_proto::member::{Book, FenceRequest, HoldAnswer, RelayStats, WireRequest};
use engine::{Engine, HEADER, PORT};
use tonic::Status;

use crate::{Service, failed};

const DEV: &str = "cut0";
const MARK: i32 = 0x435554;

pub struct Relay {
    state: Arc<Mutex<Engine>>,
    alive: Arc<AtomicBool>,
    generation: u64,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

fn generation() -> Result<u64, Status> {
    fs::read_to_string("/sys/kernel/virtax/restored")
        .map_err(failed)?
        .split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| failed("missing Virtax restore generation"))
}

fn counters() -> Result<u64, Status> {
    let mut total = 0u64;
    for name in ["tx_dropped", "rx_dropped", "tx_errors", "rx_errors"] {
        let path = format!("/sys/class/net/{DEV}/statistics/{name}");
        total = total.saturating_add(
            fs::read_to_string(path)
                .map_err(failed)?
                .trim()
                .parse()
                .map_err(failed)?,
        );
    }
    Ok(total)
}

fn tun() -> io::Result<File> {
    let fd = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/net/tun")?;
    // SAFETY: ifreq is a C structure whose fields and union accept zero.
    // The zeroed tail also terminates the short, fixed ASCII name.
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    for (to, from) in req.ifr_name.iter_mut().zip(DEV.bytes()) {
        *to = from as _;
    }
    req.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as _;
    // SAFETY: TUNSETIFF takes a writable ifreq and the live TUN descriptor.
    if unsafe { libc::ioctl(fd.as_raw_fd(), libc::TUNSETIFF, &mut req) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

fn set_option(fd: RawFd, name: i32, value: i32) -> io::Result<()> {
    // SAFETY: each of the three SOL_SOCKET options below takes an int.
    let code = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            name,
            std::ptr::from_ref(&value).cast(),
            std::mem::size_of_val(&value) as _,
        )
    };
    if code < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn outer() -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
    socket.set_nonblocking(true)?;
    set_option(socket.as_raw_fd(), libc::SO_MARK, MARK)?;
    set_option(socket.as_raw_fd(), libc::SO_RCVBUF, 4 << 20)?;
    set_option(socket.as_raw_fd(), libc::SO_SNDBUF, 4 << 20)?;
    Ok(socket)
}

fn table(request: &WireRequest) -> Result<BTreeMap<Ipv4Addr, Ipv4Addr>, Status> {
    if request.peers.len() >= channel::MAX_MEMBERS {
        return Err(Status::invalid_argument(
            "at most 32 members in channel mode",
        ));
    }
    request
        .peers
        .iter()
        .map(|(key, val)| Ok((key.parse().map_err(failed)?, val.parse().map_err(failed)?)))
        .collect()
}

impl Relay {
    pub async fn create(service: &Service, request: &WireRequest) -> Result<Self, Status> {
        let local: Ipv4Addr = request.vip.parse().map_err(failed)?;
        let epoch = channel::identity(&request.holder).map_err(failed)?;
        let engine = Engine::new(local, epoch, &table(request)?).map_err(failed)?;
        let generation = generation()?;
        let tun = tun().map_err(|e| failed(format!("open TUN: {e}")))?;
        let udp = outer().map_err(|e| failed(format!("relay socket: {e}")))?;
        // Closed test network. No peer can talk over the real NIC outside
        // this marked socket, even while the virtual devices are remapped.
        // This table is permanent; release never shells out to nft.
        service
            .nft(&format!(
                "table inet cutpeer {{\n\
               chain out {{ type filter hook output priority -350; policy accept;\n\
                 oifname {{ \"lo\", \"{DEV}\" }} accept\n\
                 meta mark {MARK} udp sport {PORT} udp dport {PORT} accept\n\
                 counter drop\n\
               }}\n\
               chain in {{ type filter hook input priority -350; policy accept;\n\
                 iifname {{ \"lo\", \"{DEV}\" }} accept\n\
                 udp sport {PORT} udp dport {PORT} accept\n\
                 counter drop\n\
               }}\n\
             }}\n"
            ))
            .await?;
        service
            .ip(&["link", "set", "dev", DEV, "mtu", &MTU.to_string(), "up"])
            .await?;
        fs::write(format!("/sys/class/net/{DEV}/tx_queue_len"), "8192\n").map_err(failed)?;
        service
            .ip(&["addr", "add", &format!("{local}/32"), "dev", DEV])
            .await?;
        service
            .ip(&[
                "route",
                "replace",
                &request.vnet,
                "dev",
                DEV,
                "src",
                &request.vip,
            ])
            .await?;
        let v6 = channel::ipv6(local).to_string();
        service
            .ip(&["-6", "addr", "add", &format!("{v6}/128"), "dev", DEV])
            .await?;
        service
            .ip(&[
                "-6",
                "route",
                "replace",
                "fdca:7554::/96",
                "dev",
                DEV,
                "src",
                &v6,
            ])
            .await?;
        let state = Arc::new(Mutex::new(engine));
        let alive = Arc::new(AtomicBool::new(true));
        {
            let state = state.clone();
            let alive = alive.clone();
            thread::Builder::new()
                .name("packet-journal".into())
                .spawn(move || {
                    pump(tun, udp, &state, &alive);
                    alive.store(false, Ordering::Release);
                })
                .map_err(failed)?;
        }
        Ok(Self {
            state,
            alive,
            generation,
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Engine>, Status> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(failed("relay thread stopped"));
        }
        self.state.lock().map_err(|_| failed("relay lock poisoned"))
    }
    pub fn same_machine(&self) -> bool {
        generation().is_ok_and(|n| n == self.generation)
    }
    pub fn held(&self) -> Result<bool, Status> {
        Ok(self.lock()?.held)
    }
    pub fn stats(&self) -> Result<RelayStats, Status> {
        let mut e = self.lock()?;
        e.stats.tun_drops = counters()?;
        Ok(e.report())
    }

    pub fn hold(&self) -> Result<HoldAnswer, Status> {
        if !self.same_machine() {
            return Err(failed("unwired guest generation"));
        }
        let mut e = self.lock()?;
        e.stats.tun_drops = counters()?;
        e.freeze().map_err(failed)
    }

    pub fn fence(&self, req: &FenceRequest) -> Result<Book, Status> {
        if !self.same_machine() {
            return Err(failed("unwired guest generation"));
        }
        let mut e = self.lock()?;
        e.stats.tun_drops = counters()?;
        e.fence(req).map_err(failed)
    }

    pub fn rewire(&mut self, request: &WireRequest) -> Result<Option<Book>, Status> {
        let now = generation()?;
        if now == self.generation {
            return Err(failed("relay did not observe a new guest generation"));
        }
        let epoch = channel::identity(&request.holder).map_err(failed)?;
        let restored = {
            let mut e = self.lock()?;
            e.stats.tun_drops = counters()?;
            let restored = Some(e.check_image(&request.parent).map_err(failed)?);
            e.remap(epoch, &table(request)?).map_err(failed)?;
            restored
        };
        self.generation = now;
        Ok(restored)
    }

    /// A lease timer in a point belongs to the source. It can never authorize
    /// a carried guest, including one restored before its lifecycle hook.
    pub fn open(&self, original_owner: Option<&str>, source: bool) -> Result<bool, Status> {
        let mut e = self.lock()?;
        if !self.same_machine() {
            return Err(failed("old lease in a copied machine"));
        }
        match counters() {
            Ok(drops) => e.stats.tun_drops = drops,
            Err(_) if source => e.record_failure("cannot read TUN counters on release"),
            Err(err) => return Err(err),
        }
        let valid =
            e.healthy().is_ok() && original_owner.is_none_or(|id| e.check_image(id).is_ok());
        if source { e.resume_source() } else { e.open() }.map_err(failed)?;
        Ok(valid)
    }
}

fn pump(mut tun: File, udp: UdpSocket, state: &Mutex<Engine>, alive: &AtomicBool) {
    let mut frame = [0u8; MTU + 1];
    let mut message = [0u8; HEADER + MTU + 1];
    let mut fds = [
        libc::pollfd {
            fd: tun.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: udp.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    while alive.load(Ordering::Acquire) {
        let Ok(mut e) = state.lock() else { return };
        for _ in 0..96 {
            if !e.can_read() {
                break;
            }
            match tun.read(&mut frame) {
                Ok(n) if (1..=MTU).contains(&n) => {
                    if let Err(err) = e.admit(&frame[..n]) {
                        e.record_failure(err);
                    }
                }
                Ok(_) => e.record_failure("invalid TUN frame length"),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    e.record_failure("TUN read failed");
                    return;
                }
            }
        }
        for _ in 0..128 {
            match udp.recv_from(&mut message) {
                Ok((n, SocketAddr::V4(src))) if src.port() == PORT => {
                    let result =
                        e.receive(*src.ip(), &message[..n], |bytes| match tun.write(bytes) {
                            Ok(len) if len == bytes.len() => Ok(()),
                            Err(err)
                                if matches!(
                                    err.kind(),
                                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                                ) =>
                            {
                                Err("retry injection")
                            }
                            _ => Err("TUN rejected a packet"),
                        });
                    if let Err(err) = result
                        && err != "retry injection"
                    {
                        e.record_failure(err);
                    }
                }
                Ok(_) => e.reject(),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break, // transient route and ICMP errors are retried
            }
        }
        e.flush(|dst, packet| {
            udp.send_to(packet, (dst, PORT))
                .is_ok_and(|n| n == packet.len())
        });
        // If a queue fills, push back on TUN. Its kernel drop counters are
        // checked at every barrier and invalidate the experiment on overflow.
        fds[0].events = if e.can_read() { libc::POLLIN } else { 0 };
        let wait = if e.busy() { 3 } else { 12 };
        drop(e);
        // SAFETY: both descriptors remain live and poll receives the size
        // of the mutable array. No lock is held while the thread sleeps.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, wait) };
        if rc < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            thread::sleep(Duration::from_millis(3));
        }
    }
}
