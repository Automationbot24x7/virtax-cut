//! cut: consistent points of a whole virtax environment, and forks of it that keep their connections.

mod bisect;
mod channels;
mod env;
mod ledger;
mod spec;
mod timing;
mod vx;

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use virtax::Client;

use env::{How, Via};

pub const CUTNET_SH: &[u8] = include_bytes!("../guest/cutnet.sh");
pub const TCP_SH: &str = include_str!("../guest/tcp.sh");
pub const LEDGER_PY: &[u8] = include_bytes!("../guest/ledger.py");
/// What a proof run calls its forks and labels its cuts with, so that it can find them again.
const PROOF: &str = "proof";

#[derive(Parser)]
#[command(name = "vx-cut", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    /// Hold every member's traffic, capture them all, let go
    Cut,
    /// Capture one after the other, waiting for each point, with nothing held
    Naive,
    /// Ask for every capture without waiting for any, with nothing held
    Burst,
    /// Pause one after the other, capture, resume
    Pause,
}

impl From<Mode> for How {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Cut => Self::Cut,
            Mode::Naive => Self::Naive,
            Mode::Burst => Self::Burst,
            Mode::Pause => Self::Pause,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Reach {
    Auto,
    /// Journal IPv4 and IPv6 packets in guest memory
    Channel,
    /// IPv4 address translation and a dropping hold, via the guest service
    Service,
    /// By running nft and ip in the machine
    Exec,
}

/// Settles how the members of a new environment are reached, and that its name is free.
async fn reach(client: &Client, name: &str, asked: Reach) -> Result<Via> {
    if env::load_env(client, name).await.is_ok() {
        bail!("there is an environment {name} already");
    }
    let has_service = client
        .guest_services()
        .get(cut_proto::SERVICE)
        .await
        .is_ok();
    Ok(match asked {
        Reach::Exec => Via::Exec,
        Reach::Service | Reach::Channel if !has_service => bail!(
            "the cluster has no guest service named {}: see the README for how to add it",
            cut_proto::SERVICE
        ),
        Reach::Service => Via::Service,
        Reach::Channel => Via::Channel,
        Reach::Auto if has_service => Via::Channel,
        Reach::Auto => Via::Exec,
    })
}

#[derive(Subcommand)]
enum Command {
    /// List the environments and the cuts in the cluster
    Ls,
    /// Validate a sealed cut and show its points and channel frontiers as JSON
    Inspect { cut: String },
    /// Show live relay counters and virtual IPv6 addresses as JSON
    Stats { env: String },
    /// Bring up the environment a file describes
    Up {
        /// The environment's file: see examples/
        file: std::path::PathBuf,
        /// How cut reaches into the members: its guest service when the cluster has it, else by
        /// running nft in them, which their images must then have
        #[arg(long, value_enum, default_value = "auto")]
        via: Reach,
    },
    /// Take one point of every machine of an environment
    Capture {
        env: String,
        #[arg(long, value_enum, default_value = "cut")]
        mode: Mode,
        /// Milliseconds between one machine's capture and the next
        #[arg(long, default_value_t = 0)]
        gap_ms: u64,
        /// Lease in milliseconds. Zero disables expiry. Shell leases round up to seconds.
        #[arg(long, default_value_t = env::LEASE_MS)]
        lease_ms: u32,
        /// Local test executable to run after all holds, before the journal fence
        #[arg(long)]
        while_held: Option<std::path::PathBuf>,
        /// Local test executable to run after the packet fence, before snapshots
        #[arg(long)]
        after_fence: Option<std::path::PathBuf>,
    },
    /// Start a new environment from a cut, on a network of its own
    Fork {
        cut: String,
        #[arg(long)]
        name: String,
        /// Also fork points that were taken without a hold, and may be of a state that never was
        #[arg(long)]
        anyway: bool,
        /// Local test executable to run after validation, before opening the fork
        #[arg(long)]
        before_release: Option<std::path::PathBuf>,
    },
    /// The members of an environment, one a line: name, machine, virtual address, real address
    Members { env: String },
    /// Capture, fork and check the fork with a command of your own, again and again
    ///
    /// The command is run with the fork's name as its last argument, and says the fork is sound
    /// by ending with 0. What it prints last is kept with the round.
    Prove {
        env: String,
        #[command(flatten)]
        rounds: Rounds,
        /// The command that checks a fork
        #[arg(last = true, required = true)]
        check: Vec<String>,
    },
    /// Take a cut now and then, and keep the newest ones
    Keep {
        env: String,
        /// Seconds from one cut to the next
        #[arg(long, default_value_t = 10)]
        every_s: u64,
        /// How many cuts to take before ending
        #[arg(long, default_value_t = 8)]
        take: u32,
        /// How many of the environment's cuts to keep: the oldest are removed beyond that
        #[arg(long, default_value_t = 16)]
        newest: usize,
    },
    /// Find the first cut of an environment whose fork fails a check, by forking a few of them
    ///
    /// The command is run with the fork's name as its last argument, and says nothing is wrong
    /// by ending with 0.
    Bisect {
        env: String,
        /// Milliseconds a fork runs before it is checked
        #[arg(long, default_value_t = 1500)]
        run_ms: u64,
        /// The command that checks a fork
        #[arg(last = true, required = true)]
        check: Vec<String>,
    },
    /// End an environment and remove its machines, disks and network
    Destroy { env: String },
    /// Let the members of an environment talk again after a cut that was ended halfway
    ///
    /// Only to be quicker than its lease: a hold nobody ends runs out by itself.
    LetGo { env: String },
    /// Remove the points of a cut
    Forget { cut: String },
    /// The ledger: an environment that can say whether a cut of it was consistent
    #[command(subcommand)]
    Ledger(Ledger),
}

#[derive(Subcommand)]
enum Ledger {
    /// Bring up a ledger
    Up {
        #[arg(long, default_value = "ledger")]
        name: String,
        #[arg(long, default_value_t = 3)]
        nodes: u32,
        /// Guest memory per ledger member
        #[arg(long, default_value_t = 128)]
        memory_mib: u64,
        /// How cut reaches into the nodes: its guest service when the cluster has it, else by
        /// running nft in them
        #[arg(long, value_enum, default_value = "auto")]
        via: Reach,
    },
    /// Stop the transfers, let those in flight land, and check the books
    Audit {
        env: String,
        /// Start the transfers again afterwards
        #[arg(long)]
        resume: bool,
    },
    /// Give a node a bug: from now on it adds one more than it was sent
    Fault { env: String, node: String },
    /// Find the first cut of a ledger whose books are wrong
    Bisect {
        env: String,
        /// Milliseconds a fork runs before it is audited
        #[arg(long, default_value_t = 1500)]
        run_ms: u64,
    },
    /// Capture, fork and audit the fork, again and again, and count the forks whose books are wrong
    Prove {
        env: String,
        #[command(flatten)]
        rounds: Rounds,
    },
}

#[derive(clap::Args)]
struct Rounds {
    #[arg(long, default_value_t = 10)]
    rounds: u32,
    #[arg(long, value_enum, default_value = "cut")]
    mode: Mode,
    /// Milliseconds between one machine's capture and the next
    #[arg(long, default_value_t = 0)]
    gap_ms: u64,
    /// Milliseconds a fork runs before it is checked
    #[arg(long, default_value_t = 1500)]
    run_ms: u64,
    /// Write every round as JSON to this file
    #[arg(long)]
    out: Option<std::path::PathBuf>,
}

#[derive(Serialize)]
struct Round {
    round: u32,
    mode: &'static str,
    gap_ms: u64,
    capture: env::CaptureTimes,
    fork_start_ms: u64,
    fork_wire_ms: u64,
    /// Probe durations after capture and fork return. These are separate
    /// from the measured ACK gaps and the end-to-end fork time below.
    talk_ms: Option<u64>,
    fork_talk_ms: Option<u64>,
    fork_to_progress_ms: Option<u64>,
    original_ack_gaps: Option<std::collections::BTreeMap<String, ledger::Gaps>>,
    witness: serde_json::Value,
    ok: bool,
    audit: serde_json::Value,
}

/// What says whether a fork is sound.
enum Check {
    /// The ledger's own books.
    Ledger,
    /// A command of the environment's owner.
    Command(Vec<String>),
}

struct Verdict {
    ok: bool,
    /// For the round's line on the screen.
    said: String,
    audit: serde_json::Value,
}

impl Check {
    /// How long an environment took to talk again after a hold, if this check can tell.
    async fn talking_again(&self, client: &Client, env: &env::Env) -> Result<Option<u64>> {
        Ok(match self {
            Self::Ledger => ledger::talking_again(client, env).await?,
            Self::Command(_) => None,
        })
    }

    async fn of(&self, client: &Client, parent: &env::Env, fork: &env::Env) -> Result<Verdict> {
        match self {
            Self::Ledger => {
                let audit = ledger::audit(client, fork).await?;
                Ok(Verdict {
                    ok: audit.ok,
                    said: format!(
                        "{:>6} transfers  off by {:>8}  torn {}  errors {}",
                        audit.transfers,
                        audit.off_by,
                        audit.torn.len(),
                        audit.errors.len() + audit.reconnected.len() + audit.idle.len()
                    ),
                    audit: serde_json::to_value(&audit)?,
                })
            }
            Self::Command(command) => {
                let (program, args) = command.split_first().expect("clap asks for a command");
                let out = tokio::process::Command::new(program)
                    .args(args)
                    .arg(&fork.name)
                    .env("CUT_ENV", &fork.name)
                    .env("CUT_PARENT", &parent.name)
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::inherit())
                    .kill_on_drop(true)
                    .output()
                    .await
                    .map_err(|error| anyhow::anyhow!("running {program}: {error}"))?;
                let printed = String::from_utf8_lossy(&out.stdout);
                let last = printed
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("");
                Ok(Verdict {
                    ok: out.status.success(),
                    said: last.chars().take(90).collect(),
                    // What the command printed last is kept as it is when it is JSON, as text otherwise.
                    audit: serde_json::from_str(last)
                        .unwrap_or_else(|_| serde_json::Value::String(last.to_owned())),
                })
            }
        }
    }
}

/// Starts a fork of a cut under a name of its own for a moment, checks it, and ends it.
async fn look(
    client: &Client,
    cut: &env::Cut,
    of: &env::Env,
    run_ms: u64,
    check: &Check,
) -> Result<Verdict> {
    let name = format!("{}-{PROOF}-look-{}", of.name, cut.id);
    let (fork, _, _) = env::fork(client, cut, &name, false)
        .await
        .with_context(|| format!("forking cut {}", cut.id))?;
    tokio::time::sleep(Duration::from_millis(run_ms)).await;
    let verdict = check.of(client, of, &fork).await;
    env::destroy(client, &fork).await?;
    verdict
}

/// Finds the first bad cut of an environment and says which one it is.
async fn bisect(client: &Client, env: &env::Env, run_ms: u64, check: Check) -> Result<()> {
    let cuts = env::cuts_of(client, &env.name).await?;
    let Some(mut search) = bisect::Search::of(cuts.len()) else {
        bail!(
            "{} has {} cuts, and a search needs two or more",
            env.name,
            cuts.len()
        );
    };
    println!(
        "{} cuts of {}, from {} to {} UTC",
        cuts.len(),
        env.name,
        env::clock(cuts[0].at),
        env::clock(cuts[cuts.len() - 1].at)
    );
    let mut looks = 0;
    let mut look_at = async |nth: usize| -> Result<bool> {
        let cut = &cuts[nth];
        let verdict = look(client, cut, env, run_ms, &check).await?;
        looks += 1;
        println!(
            "  cut {:>3} of {} {} {}  {}  {}",
            nth + 1,
            cuts.len(),
            cut.id,
            env::clock(cut.at),
            verdict.said,
            if verdict.ok { "GOOD" } else { "BAD" }
        );
        Ok(verdict.ok)
    };
    // The ends first: a search between two that are not what they are taken for finds nothing.
    if !look_at(0).await? {
        bail!("the oldest cut is bad already: what went wrong is older than the cuts");
    }
    if look_at(cuts.len() - 1).await? {
        bail!("the newest cut is good: there is nothing to find");
    }
    while let Some(nth) = search.next() {
        let is_good = look_at(nth).await?;
        search.found(nth, is_good);
    }
    let (good, bad) = (&cuts[search.last_good()], &cuts[search.first_bad()]);
    println!(
        "it went wrong between {} and {} UTC, found with {looks} forks",
        env::clock(good.at),
        env::clock(bad.at)
    );
    println!("  last good: vx-cut fork {} --name NAME", good.id);
    println!("  first bad: vx-cut fork {} --name NAME", bad.id);
    Ok(())
}

fn ledger_alive(original: Option<u64>, fork: Option<u64>) -> bool {
    original.is_some() && fork.is_some()
}

#[test]
fn a_silent_original_invalidates_a_live_fork_result() {
    assert!(!ledger_alive(None, Some(5)));
}

/// Captures an environment, forks the cut, lets the fork run and checks it, `rounds` times over,
/// and leaves nothing behind.
async fn prove(client: &Client, env: &env::Env, rounds: Rounds, check: Check) -> Result<()> {
    let Rounds {
        rounds,
        mode,
        gap_ms,
        run_ms,
        out,
    } = rounds;
    let how: How = mode.into();
    if matches!(check, Check::Ledger) {
        // An audit without --resume leaves the transfers stopped, and a still ledger is sound
        // however it is captured.
        ledger::run(client, env, true).await?;
    }
    let mut all = Vec::new();
    for round in 1..=rounds {
        let gap = Duration::from_millis(gap_ms);
        let mark = format!("{}-{round}", env::now_ms());
        if matches!(check, Check::Ledger) {
            ledger::arm(client, env, &mark).await?;
        }
        let (cut, capture) =
            env::capture(client, env, how, gap, env::LEASE_MS, Some(PROOF)).await?;
        let talk_ms = check.talking_again(client, env).await?;
        timing::mark("original-probed", "-");
        let original_ack_gaps = if matches!(check, Check::Ledger) {
            Some(ledger::gaps(client, env, &mark).await?)
        } else {
            None
        };
        // Use the public restore path, including deserialization of the stored labels.
        let cut = env::load_cut(client, &cut.id).await?;
        let name = format!("job-{PROOF}-{}-{round}", cut.id);
        // Of any kind: finding out what comes of the unsound ones is what this is for.
        let fork_at = Instant::now();
        let forked = env::fork(client, &cut, &name, true).await;
        let (fork, fork_start_ms, fork_wire_ms) = match forked {
            Ok(forked) => forked,
            Err(error) => {
                env::forget(client, &cut).await.ok();
                return Err(error.context(format!("forking round {round}")));
            }
        };
        let fork_talk_ms = check.talking_again(client, &fork).await;
        let fork_to_progress_ms = match &fork_talk_ms {
            Ok(Some(_)) => Some(fork_at.elapsed().as_millis() as u64),
            _ => None,
        };
        timing::mark("fork-probed", "-");
        tokio::time::sleep(Duration::from_millis(run_ms)).await;
        let verdict = check.of(client, env, &fork).await;
        env::destroy(client, &fork).await?;
        env::forget(client, &cut).await?;
        let (mut verdict, fork_talk_ms) = (verdict?, fork_talk_ms?);
        if matches!(check, Check::Ledger) && verdict.ok && !ledger_alive(talk_ms, fork_talk_ms) {
            verdict.ok = false;
            verdict
                .said
                .push_str("  a connection of the original or fork stayed silent");
        }
        let talk = match (talk_ms, fork_talk_ms) {
            (Some(original), Some(fork)) => format!("talking after {original:>4}/{fork:<4} ms  "),
            _ => String::new(),
        };
        println!(
            "{:>5} #{round:<3} capture {:>4} ms  fork {:>4}+{:<4} ms  {talk}{}  {}",
            how.word(),
            capture.hold_ms + capture.capture_ms + capture.release_ms,
            fork_start_ms,
            fork_wire_ms,
            verdict.said,
            if verdict.ok { "CONSISTENT" } else { "BROKEN" }
        );
        all.push(Round {
            round,
            mode: how.word(),
            gap_ms,
            capture,
            fork_start_ms,
            fork_wire_ms,
            talk_ms,
            fork_talk_ms,
            fork_to_progress_ms,
            original_ack_gaps,
            witness: channels::inspect(&cut)?,
            ok: verdict.ok,
            audit: verdict.audit,
        });
        // After every round, so that a run that is ended or fails keeps the rounds it had.
        if let Some(path) = &out {
            std::fs::write(path, serde_json::to_string_pretty(&all)?)?;
        }
    }
    let good = all.iter().filter(|round| round.ok).count();
    println!(
        "{} with {gap_ms} ms between captures: {good} of {} forks consistent",
        how.word(),
        all.len()
    );
    if let Some(path) = out {
        println!("rounds written to {}", path.display());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    timing::mark("start", "-");
    let cli = Cli::parse();
    let client = Client::from_env().await?;
    match cli.command {
        Command::Ls => {
            for (name, machines) in env::list_envs(&client).await? {
                println!("environment {name}: {machines} machines");
            }
            for (at, id, of, points) in env::list_cuts(&client).await? {
                let done = env::load_cut(&client, &id).await.is_ok_and(|c| c.done);
                println!(
                    "cut {id}: {points} points of {of}, taken {}{}",
                    env::clock(at),
                    if done { "" } else { " (not finished)" }
                );
            }
        }
        Command::Inspect { cut } => {
            let cut = env::load_cut(&client, &cut).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&channels::inspect(&cut)?)?
            );
        }
        Command::Stats { env } => {
            let env = env::load_env(&client, &env).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&channels::stats(&client, &env).await?)?
            );
        }
        Command::Capture {
            env,
            mode,
            gap_ms,
            lease_ms,
            while_held,
            after_fence,
        } => {
            let env = env::load_env(&client, &env).await?;
            let gap = Duration::from_millis(gap_ms);
            let hooks = env::CaptureHooks {
                held: while_held.as_deref(),
                fenced: after_fence.as_deref(),
            };
            let (cut, times) =
                env::capture_with(&client, &env, mode.into(), gap, lease_ms, None, hooks).await?;
            println!(
                "cut {} of {}: {} points; held {} ms, captured in {} ms, let go in {} ms, stored and sealed in {} ms",
                cut.id,
                env.name,
                cut.points.len(),
                times.hold_ms,
                times.capture_ms,
                times.release_ms,
                times.seal_ms
            );
        }
        Command::Fork {
            cut,
            name,
            anyway,
            before_release,
        } => {
            let cut = env::load_cut(&client, &cut).await?;
            let (env, started, wired) =
                env::fork_with(&client, &cut, &name, anyway, before_release.as_deref()).await?;
            println!(
                "environment {name}: {} machines from cut {} of {} (taken by {}), started in {started} ms, addresses set in {wired} ms",
                env.members.len(),
                cut.id,
                cut.env,
                cut.how
            );
            for member in &env.members {
                println!(
                    "  {} {} at {} as {}",
                    member.name, member.machine, member.real, member.vip
                );
            }
        }
        Command::Destroy { env } => {
            if env::end(&client, &env).await? == 0 {
                bail!("there is no environment {env}");
            }
            println!("removed {env}");
        }
        Command::LetGo { env } => {
            let env = env::load_env(&client, &env).await?;
            env::let_go(&client, &env).await?;
            println!("every member of {} may talk", env.name);
        }
        Command::Forget { cut } => {
            let cut = env::for_removal(&client, &cut).await?;
            env::forget(&client, &cut).await?;
            println!("removed the {} points of cut {}", cut.points.len(), cut.id);
        }
        Command::Up { file, via } => {
            let text = std::fs::read_to_string(&file)
                .map_err(|error| anyhow::anyhow!("reading {}: {error}", file.display()))?;
            let spec = spec::Spec::read(&text)?;
            let via = reach(&client, &spec.name, via).await?;
            let at = Instant::now();
            let beside = file.parent().unwrap_or(std::path::Path::new("."));
            let env = env::up(&client, &spec, via, beside).await?;
            println!(
                "{}: {} members up in {} s, reached by {}",
                env.name,
                env.members.len(),
                at.elapsed().as_secs(),
                via.word()
            );
            for member in &env.members {
                println!(
                    "  {} {} at {} as {}",
                    member.name, member.machine, member.real, member.vip
                );
            }
        }
        Command::Ledger(Ledger::Up {
            name,
            nodes,
            via,
            memory_mib,
        }) => {
            let via = reach(&client, &name, via).await?;
            let at = Instant::now();
            let env = ledger::up(&client, &name, nodes, via, memory_mib).await?;
            println!(
                "ledger {name}: {nodes} nodes up in {} s, reached by {}",
                at.elapsed().as_secs(),
                via.word()
            );
            for member in &env.members {
                println!(
                    "  {} {} at {} as {}",
                    member.name, member.machine, member.real, member.vip
                );
            }
        }
        Command::Ledger(Ledger::Audit { env, resume }) => {
            let env = env::load_env(&client, &env).await?;
            let audit = ledger::audit(&client, &env).await;
            // Also when the audit could not be made: it has stopped the transfers by then.
            if resume {
                ledger::run(&client, &env, true).await?;
            }
            let audit = audit?;
            println!("{}", serde_json::to_string_pretty(&audit)?);
            if !audit.ok {
                std::process::exit(1);
            }
        }
        Command::Ledger(Ledger::Prove { env, rounds }) => {
            let env = env::load_env(&client, &env).await?;
            prove(&client, &env, rounds, Check::Ledger).await?;
        }
        Command::Prove { env, rounds, check } => {
            let env = env::load_env(&client, &env).await?;
            prove(&client, &env, rounds, Check::Command(check)).await?;
        }
        Command::Keep {
            env,
            every_s,
            take,
            newest,
        } => {
            let env = env::load_env(&client, &env).await?;
            let mut every = tokio::time::interval(Duration::from_secs(every_s.max(1)));
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            for _ in 0..take {
                every.tick().await;
                let (cut, times) =
                    env::capture(&client, &env, How::Cut, Duration::ZERO, env::LEASE_MS, None)
                        .await?;
                let cuts = env::cuts_of(&client, &env.name).await?;
                let old = cuts.len().saturating_sub(newest.max(1));
                for cut in &cuts[..old] {
                    env::forget(&client, cut).await?;
                }
                println!(
                    "cut {} at {} UTC, in {} ms; {} kept",
                    cut.id,
                    env::clock(cut.at),
                    times.hold_ms + times.capture_ms + times.release_ms,
                    cuts.len() - old
                );
            }
        }
        Command::Bisect { env, run_ms, check } => {
            let env = env::load_env(&client, &env).await?;
            bisect(&client, &env, run_ms, Check::Command(check)).await?;
        }
        Command::Ledger(Ledger::Bisect { env, run_ms }) => {
            let env = env::load_env(&client, &env).await?;
            bisect(&client, &env, run_ms, Check::Ledger).await?;
        }
        Command::Ledger(Ledger::Fault { env, node }) => {
            let env = env::load_env(&client, &env).await?;
            ledger::fault(&client, &env, &node).await?;
            println!(
                "{node} adds one more than it is sent from {} UTC on",
                env::clock(env::now_ms())
            );
        }
        Command::Members { env } => {
            for member in env::load_env(&client, &env).await?.members {
                println!(
                    "{} {} {} {}",
                    member.name, member.machine, member.vip, member.real
                );
            }
        }
    }
    Ok(())
}
