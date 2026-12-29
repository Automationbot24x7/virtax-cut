//! The guest service of cut.
//!
//! virtax's init starts this in every machine that has the service, and talks to it over a socket:
//! its own two calls (`Configure`, `Hook`), and whatever `cut` asks through `vx machine call`.
//!
//! It keeps the member's address layer and its hold. Both live in the machine's kernel as nftables
//! rules, so they are part of every point of the machine, and a fork wakes with them as they were.
//! The service brings its own `nft` and `ip`, beside itself in its image, so the machine's own
//! image needs neither.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use cut_proto::guest::guest_server::{Guest, GuestServer};
use cut_proto::guest::{ConfigureAnswer, ConfigureRequest, Hook, HookAnswer, HookRequest};
use cut_proto::member::member_server::{Member, MemberServer};
use cut_proto::member::{
    FenceRequest, FenceAnswer,
    HoldAnswer, HoldRequest, ReleaseAnswer, ReleaseRequest, StatusAnswer, StatusRequest,
    WireAnswer, WireRequest,
};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use tonic::{Request, Response, Status};

/// How long a machine started from a point is waited for to have its new address.
const ADDRESS_WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    vnet: String,
    vip: String,
    real: String,
    peers: BTreeMap<String, String>,
    /// What was found when it was last started from a point.
    woke: Option<Woke>,
    /// Wired at a new address before the word came that the machine was started from a point.
    ahead_of_hook: bool,
    /// Whose hold it is, while there is one.
    holder: String,
    /// The hold that ended last: whose it was, and whether its holder ended it. A holder whose
    /// answer was lost on the way asks again, and is told the same; one whose hold was ended by its
    /// lease or by another is told that.
    ended: Option<(String, bool)>,
    /// Goes up whenever the hold is taken, let go or taken over; a lease acts only if it is
    /// still the one it was given.
    turn: u64,
    leases_run_out: u64,
}

struct Service {
    /// Where the image's files are: the tools are beside this program.
    root: PathBuf,
    /// One call at a time: each is a few commands that must not interleave.
    state: Mutex<State>,
}

type Shared = Arc<Service>;

/// Where held packets go: an address of the machine's own loopback net that nothing else uses.
const SINK: &str = "127.99.117.116";

/// Makes TCP in this machine quick to speak again after a silence.
///
/// What a hold swallows, TCP sends again, and it waits twice as long before every try, up to two
/// minutes: after a hold of some seconds the next try can be as many seconds away. With these a
/// connection tries at least once a second, so it is back within a second of being let go.
///
/// A connection is given up after a number of tries, not a time, so that number goes up with it:
/// at one a second the kernel's own 15 would end every connection some 13 seconds into a hold.
/// 255 is the most there is, a little over four minutes. So does the number for a connection its
/// program has closed with bytes still to send: its last words would be lost 2 seconds into a hold.
/// One that is being opened has a number of its own too, 6, and would be given up after 7 seconds:
/// 127 is the most for that. The answer to a new connection does not follow the cap in this kernel
/// (6.18): it waits twice as long every time, so 7 tries of it are four minutes as well.
fn quick_to_speak_again() {
    // A kernel older than 6.15 has no tcp_rto_max_ms, and does without. It keeps its number of tries
    // too: 255 of them with two minutes between would be hours.
    if !Path::new("/proc/sys/net/ipv4/tcp_rto_max_ms").exists() {
        return;
    }
    for (name, value) in [
        // First, so that there is no moment with short waits and few tries.
        ("tcp_retries2", "255"),
        ("tcp_orphan_retries", "255"),
        ("tcp_syn_retries", "127"),
        ("tcp_synack_retries", "7"),
        ("tcp_rto_max_ms", "1000"),
    ] {
        if let Err(error) = std::fs::write(format!("/proc/sys/net/ipv4/{name}"), value) {
            eprintln!("cut-guest: {name} stays as it is: {error}");
        }
    }
}

fn failed(what: impl std::fmt::Display) -> Status {
    Status::internal(what.to_string())
}

impl Service {
    /// The dynamic loader in the image, if the tools there need one.
    fn loader(&self) -> Option<PathBuf> {
        let lib = self.root.join("lib");
        std::fs::read_dir(lib).ok()?.flatten().map(|e| e.path()).find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("ld-musl-") || name.starts_with("ld-linux"))
        })
    }

    /// A command that runs one of the image's programs with the image's own libraries, whatever
    /// the machine itself has or lacks.
    fn tool(&self, program: &str) -> tokio::process::Command {
        let path = self.root.join(program);
        let mut command = match self.loader() {
            Some(loader) if path.exists() => {
                let mut command = tokio::process::Command::new(loader);
                command
                    .arg("--library-path")
                    .arg(format!(
                        "{}:{}",
                        self.root.join("lib").display(),
                        self.root.join("usr/lib").display()
                    ))
                    .arg(path);
                command
            }
            // Outside its image, as in a test: whatever the machine has.
            _ => tokio::process::Command::new(
                Path::new(program).file_name().unwrap_or(program.as_ref()),
            ),
        };
        command.stdin(Stdio::null()).kill_on_drop(true);
        command
    }

    async fn ip(&self, args: &[&str]) -> Result<String, Status> {
        let mut command = self.tool("bin/busybox");
        // Outside the image the fallback is `busybox` too, and `ip` is its applet either way.
        let out = command.arg("ip").args(args).output().await.map_err(failed)?;
        if !out.status.success() {
            return Err(failed(format!(
                "ip {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Runs an nftables script as one transaction.
    async fn nft(&self, script: &str) -> Result<(), Status> {
        let mut child = self
            .tool("usr/sbin/nft")
            .args(["-f", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(script.as_bytes()).await.map_err(failed)?;
        }
        let out = child.wait_with_output().await.map_err(failed)?;
        if !out.status.success() {
            return Err(failed(format!(
                "nft: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(())
    }

    /// Whether the kernel holds this member now. The kernel is asked, not this program's memory:
    /// it is the kernel that keeps the packets in.
    async fn held(&self) -> bool {
        self.tool("usr/sbin/nft")
            .args(["list", "table", "ip", "cuthold"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success())
    }

    /// Keeps this member's packets to the others in.
    ///
    /// They are not dropped on their way out. The kernel tells the sender of a packet that is, and
    /// takes a connection it could not answer for as lost: one that was just being opened would be
    /// gone a second into a hold. They are sent to an address of this machine where nothing takes
    /// them, which to the sender looks like a network that says nothing.
    ///
    /// What drops them there stays when the hold goes: a packet on its way then must not arrive.
    async fn hold<'a>(
        &self,
        vnet: &'a str,
        reals: impl Iterator<Item = &'a String>,
    ) -> Result<(), Status> {
        // Said so that saying it twice is the same as saying it once.
        let mut script = String::from(
            "add table ip cutsink\n\
             add chain ip cutsink in { type filter hook prerouting priority -400; policy accept; }\n\
             flush chain ip cutsink in\n",
        );
        script.push_str(&format!("add rule ip cutsink in ip daddr {SINK} drop\n"));
        script.push_str(
            "add table ip cuthold\n\
             add chain ip cuthold out { type route hook output priority -350; policy accept; }\n\
             flush chain ip cuthold out\n\
             add rule ip cuthold out oifname \"lo\" accept\n",
        );
        for to in std::iter::once(vnet).chain(reals.map(String::as_str)) {
            script.push_str(&format!(
                "add rule ip cuthold out ip daddr {to} ip daddr set {SINK} notrack\n"
            ));
        }
        self.nft(&script).await
    }

    async fn release(&self) -> Result<(), Status> {
        if self.held().await {
            self.nft("delete table ip cuthold\n").await?;
        }
        Ok(())
    }

    /// Waits until the machine has the address virtax gave it and a way out, and answers the
    /// gateway and the device of that way. A machine started from a point gets both a moment
    /// after it starts, and its old routes go when they come.
    async fn way_out(&self, real: &str) -> Result<(String, String), Status> {
        let until = tokio::time::Instant::now() + ADDRESS_WAIT;
        loop {
            let addresses = self.ip(&["-4", "-o", "addr", "show"]).await?;
            let route = self.ip(&["-4", "route", "show", "default"]).await?;
            let words: Vec<&str> = route.split_whitespace().collect();
            let gateway = words.iter().position(|w| *w == "via").and_then(|at| words.get(at + 1));
            let device = words.iter().position(|w| *w == "dev").and_then(|at| words.get(at + 1));
            if addresses.contains(&format!(" {real}/"))
                && let (Some(gateway), Some(device)) = (gateway, device)
            {
                return Ok(((*gateway).to_owned(), (*device).to_owned()));
            }
            if tokio::time::Instant::now() >= until {
                return Err(Status::deadline_exceeded(format!(
                    "the address {real} never arrived on this machine"
                )));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Whether a member was held before this program held it again.
///
/// Kept, not used up by the first call that asks: a caller whose answer was lost on the way asks
/// again, and by then the member is held in any case. Told "held" then, it would vouch for a fork
/// that woke free.
struct Woke {
    held: bool,
    /// Whose hold that was.
    by: String,
    /// Who asked, once someone has: every fork is wired under a name of its own. When another asks,
    /// this member has been started from a point since, and what is known here is of the machine it
    /// was copied from.
    wired_by: Option<String>,
}

impl Woke {
    fn answer(&mut self, who: &str) -> Option<(bool, String)> {
        match &self.wired_by {
            Some(before) if before != who => None,
            _ => {
                self.wired_by = Some(who.to_owned());
                Some((self.held, self.by.clone()))
            }
        }
    }
}

struct Api(Shared);

#[tonic::async_trait]
impl Member for Api {
    async fn wire(&self, request: Request<WireRequest>) -> Result<Response<WireAnswer>, Status> {
        let wire = request.into_inner();
        let service = &self.0;
        let mut state = service.state.lock().await;
        // Asked before anything is held again. When this machine was started from a point, the hook
        // has held it since, and what it found when it did is the answer.
        let (was_held, held_by) = match state.woke.as_mut().and_then(|woke| woke.answer(&wire.holder)) {
            Some(found) => found,
            None => {
                // Wired before, and now by another: this is a fork the hook has not told of yet.
                state.ahead_of_hook = !state.real.is_empty();
                let held = service.held().await;
                let by = if held { state.holder.clone() } else { String::new() };
                state.woke = Some(Woke { held, by: by.clone(), wired_by: Some(wire.holder.clone()) });
                (held, by)
            }
        };
        quick_to_speak_again();
        // Held first, and still held at the end: the caller lets go when every member has its
        // new maps. One let go earlier would reach a peer that does not know its new address,
        // and that peer's kernel would answer the stranger with a reset.
        service.hold(&wire.vnet, wire.peers.values()).await?;
        state.turn += 1;
        state.holder = wire.holder;
        let (gateway, device) = service.way_out(&wire.real).await?;
        let vip = format!("{}/32", wire.vip);
        // The virtual address may be there already, in a fork or on a second wiring.
        if !service.ip(&["-4", "-o", "addr", "show", "dev", "lo"]).await?.contains(&format!(" {vip}")) {
            service.ip(&["addr", "add", &vip, "dev", "lo"]).await?;
        }
        service
            .ip(&[
                "route", "replace", &wire.vnet, "via", &gateway, "dev", &device, "onlink", "src",
                &wire.vip,
            ])
            .await?;
        // When a machine starts from a point its routes go before it gets new ones, and in that
        // moment whoever sends is told there is no way: a connection being opened is lost for it.
        // This route stays, counts only when there is no other, and leads nowhere: what takes it is
        // lost in silence, as in a hold.
        service
            .ip(&["route", "replace", &wire.vnet, "dev", "lo", "metric", "4096", "src", &wire.vip])
            .await?;
        let pairs = |from_virtual: bool| {
            wire.peers
                .iter()
                .map(|(vip, real)| {
                    if from_virtual { format!("{vip} : {real}") } else { format!("{real} : {vip}") }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let elements = |pairs: String| {
            if pairs.is_empty() { String::new() } else { format!("elements = {{ {pairs} }}") }
        };
        // One transaction: no packet is ever rewritten with half of the old maps and half of the new.
        service
            .nft(&format!(
                "table ip cut {{}}\n\
                 delete table ip cut\n\
                 table ip cut {{\n\
                   map v2r {{ type ipv4_addr : ipv4_addr; {} }}\n\
                   map r2v {{ type ipv4_addr : ipv4_addr; {} }}\n\
                   chain out {{ type filter hook output priority raw; policy accept;\n\
                     ip daddr set ip daddr map @v2r ip saddr set {} notrack\n\
                   }}\n\
                   chain in {{ type filter hook prerouting priority raw; policy accept;\n\
                     ip saddr set ip saddr map @r2v ip daddr set {} notrack\n\
                   }}\n\
                 }}\n",
                elements(pairs(true)),
                elements(pairs(false)),
                wire.real,
                wire.vip
            ))
            .await?;
        state.vnet = wire.vnet;
        state.vip = wire.vip;
        state.real = wire.real;
        state.peers = wire.peers.into_iter().collect();
        Ok(Response::new(WireAnswer { was_held, holder: held_by, restored: None }))
    }

    async fn hold(&self, request: Request<HoldRequest>) -> Result<Response<HoldAnswer>, Status> {
        let HoldRequest { lease_ms: lease, holder, vnet, reals, .. } = request.into_inner();
        let service = &self.0;
        let mut state = service.state.lock().await;
        if vnet.is_empty() {
            return Err(Status::invalid_argument("held from what?"));
        }
        // Not when the holder is not known, after this program was started again: then there is no
        // one to ask, and the one who held will find that its hold was broken.
        if service.held().await && !state.holder.is_empty() && state.holder != holder {
            return Err(Status::failed_precondition(format!(
                "this member is held by {} already",
                state.holder
            )));
        }
        service.hold(&vnet, reals.iter()).await?;
        state.turn += 1;
        state.holder = holder;
        // Known from `Wire` already, unless this program was started again since.
        state.vnet = vnet;
        if lease > 0 {
            let (turn, service) = (state.turn, Arc::clone(service));
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(u64::from(lease))).await;
                let mut state = service.state.lock().await;
                // Only if nothing happened to the hold meanwhile: not let go, not taken again,
                // and the machine not started from a point, where the hold is the fork's to end.
                if state.turn == turn && service.release().await.is_ok() {
                    state.turn += 1;
                    state.ended = Some((std::mem::take(&mut state.holder), false));
                    state.leases_run_out += 1;
                }
            });
        }
        Ok(Response::new(HoldAnswer::default()))
    }

    async fn fence(&self, _: Request<FenceRequest>) -> Result<Response<FenceAnswer>, Status> {
        Err(Status::failed_precondition("this member is not using packet journals"))
    }

    async fn release(
        &self,
        request: Request<ReleaseRequest>,
    ) -> Result<Response<ReleaseAnswer>, Status> {
        let holder = request.into_inner().holder;
        let service = &self.0;
        let mut state = service.state.lock().await;
        if let Some((whose, was_held)) = &state.ended
            && !holder.is_empty()
            && *whose == holder
        {
            return Ok(Response::new(ReleaseAnswer { was_held: *was_held }));
        }
        if !holder.is_empty() && !state.holder.is_empty() && state.holder != holder {
            return Ok(Response::new(ReleaseAnswer { was_held: false }));
        }
        let was_held = service.held().await && (holder.is_empty() || state.holder == holder);
        service.release().await?;
        state.turn += 1;
        if !state.holder.is_empty() {
            let by_its_holder = was_held && !holder.is_empty();
            state.ended = Some((std::mem::take(&mut state.holder), by_its_holder));
        }
        Ok(Response::new(ReleaseAnswer { was_held }))
    }

    async fn status(&self, _: Request<StatusRequest>) -> Result<Response<StatusAnswer>, Status> {
        let service = &self.0;
        let state = service.state.lock().await;
        Ok(Response::new(StatusAnswer {
            held: service.held().await,
            forked: state.woke.as_ref().is_some_and(|woke| woke.wired_by.is_none()),
            vnet: state.vnet.clone(),
            vip: state.vip.clone(),
            real: state.real.clone(),
            peers: state.peers.clone().into_iter().collect(),
            leases_run_out: state.leases_run_out,
            relay: None,
        }))
    }
}

#[tonic::async_trait]
impl Guest for Api {
    async fn configure(
        &self,
        _: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureAnswer>, Status> {
        // Nothing to configure: a member learns its place from `Wire`, since that changes with
        // every fork and a machine's config does not.
        // This, though, is for every connection, and a connection takes it from the moment it is made.
        quick_to_speak_again();
        Ok(Response::new(ConfigureAnswer { configured: true }))
    }

    async fn hook(&self, request: Request<HookRequest>) -> Result<Response<HookAnswer>, Status> {
        if request.into_inner().moment == Hook::AfterStartFromPoint as i32 {
            let service = &self.0;
            let mut state = service.state.lock().await;
            // This is a fork. Whatever lease the hold had was the original's: here the hold ends
            // when the fork has been wired, and not before. Take it again in case the point was
            // taken without one, so that this member says nothing with the addresses of the
            // environment it was copied from.
            if std::mem::take(&mut state.ahead_of_hook) {
                // The word came late: this member has its place in the fork already.
                return Ok(Response::new(HookAnswer { done: true }));
            }
            state.turn += 1;
            let held = service.held().await;
            let by = if held { state.holder.clone() } else { String::new() };
            state.woke = Some(Woke { held, by, wired_by: None });
            if !state.vnet.is_empty() {
                service.hold(&state.vnet, state.peers.values()).await?;
            }
        }
        Ok(Response::new(HookAnswer { done: true }))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // init adds the socket's path as the last argument.
    let socket = std::env::args().next_back().ok_or("no socket path given")?;
    let me = std::env::current_exe()?;
    // The program is at bin/ in its image.
    let root = me
        .parent()
        .and_then(Path::parent)
        .ok_or("no directory above this program")?
        .to_owned();
    let service: Shared = Arc::new(Service {
        root,
        state: Mutex::new(State::default()),
    });
    if let Some(dir) = Path::new(&socket).parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A socket left by a run that ended.
    let _ = std::fs::remove_file(&socket);
    let listener = tokio::net::UnixListener::bind(&socket)?;
    eprintln!("cut-guest: answering on {socket}");
    tonic::transport::Server::builder()
        .add_service(GuestServer::new(Api(Arc::clone(&service))))
        .add_service(MemberServer::new(Api(service)))
        .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Woke;

    #[test]
    fn a_caller_that_asks_again_is_told_the_same() {
        let mut woke = Woke { held: true, by: "cut".to_owned(), wired_by: None };
        assert_eq!(woke.answer("fork"), Some((true, "cut".to_owned())));
        assert_eq!(woke.answer("fork"), Some((true, "cut".to_owned())));
    }

    #[test]
    fn what_a_machine_was_copied_from_does_not_answer_for_it() {
        let mut woke = Woke { held: true, by: "cut".to_owned(), wired_by: Some("fork".to_owned()) };
        assert_eq!(woke.answer("fork of the fork"), None);
    }
}
