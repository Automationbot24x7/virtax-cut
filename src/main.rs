//! cut: consistent points of a whole virtax environment, and forks of it that keep their connections.

mod env;
mod ledger;
mod spec;
mod vx;

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use virtax::Client;

use env::{How, Via};

pub const CUTNET_SH: &[u8] = include_bytes!("../guest/cutnet.sh");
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
    /// Through cut's guest service
    Service,
    /// By running nft and ip in the machine
    Exec,
}

/// Settles how the members of a new environment are reached, and that its name is free.
async fn reach(client: &Client, name: &str, asked: Reach) -> Result<Via> {
    if env::load_env(client, name).await.is_ok() {
        bail!("there is an environment {name} already");
    }
    let has_service = client.guest_services().get(cut_proto::SERVICE).await.is_ok();
    Ok(match asked {
        Reach::Exec => Via::Exec,
        Reach::Service if !has_service => bail!(
            "the cluster has no guest service named {}: see the README for how to add it",
            cut_proto::SERVICE
        ),
        Reach::Service => Via::Service,
        Reach::Auto if has_service => Via::Service,
        Reach::Auto => Via::Exec,
    })
}

#[derive(Subcommand)]
enum Command {
    /// List the environments and the cuts in the cluster
    Ls,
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
        /// Milliseconds a member stays held if nobody lets it go (guest service only)
        #[arg(long, default_value_t = env::LEASE_MS)]
        lease_ms: u32,
    },
    /// Start a new environment from a cut, on a network of its own
    Fork {
        cut: String,
        #[arg(long)]
        name: String,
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
    /// End an environment and remove its machines, disks and network
    Destroy { env: String },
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
                        audit.errors.len() + audit.reconnected.len()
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
                let last = printed.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("");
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

/// Captures an environment, forks the cut, lets the fork run and checks it, `rounds` times over,
/// and leaves nothing behind.
async fn prove(client: &Client, env: &env::Env, rounds: Rounds, check: Check) -> Result<()> {
    let Rounds { rounds, mode, gap_ms, run_ms, out } = rounds;
    let how: How = mode.into();
    let swept = env::sweep(client, &env.name, PROOF).await?;
    if swept > 0 {
        println!("removed {swept} things an earlier run left behind");
    }
    let mut all = Vec::new();
    for round in 1..=rounds {
        let gap = Duration::from_millis(gap_ms);
        let (cut, capture) =
            env::capture(client, env, how, gap, env::LEASE_MS, Some(PROOF)).await?;
        let name = format!("{}-{PROOF}-{}-{round}", env.name, how.word());
        let forked = env::fork(client, &cut, &name).await;
        let (fork, fork_start_ms, fork_wire_ms) = match forked {
            Ok(forked) => forked,
            Err(error) => {
                // Leave nothing behind: the machines that did start are found by their label.
                if let Ok(partial) = env::load_env(client, &name).await {
                    env::destroy(client, &partial).await.ok();
                }
                env::forget(client, &cut).await.ok();
                return Err(error.context(format!("forking round {round}")));
            }
        };
        tokio::time::sleep(Duration::from_millis(run_ms)).await;
        let verdict = check.of(client, env, &fork).await;
        env::destroy(client, &fork).await?;
        env::forget(client, &cut).await?;
        let verdict = verdict?;
        println!(
            "{:>5} #{round:<3} capture {:>4} ms  fork {:>4}+{:<4} ms  {}  {}",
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
            ok: verdict.ok,
            audit: verdict.audit,
        });
    }
    let good = all.iter().filter(|round| round.ok).count();
    println!(
        "{} with {gap_ms} ms between captures: {good} of {} forks consistent",
        how.word(),
        all.len()
    );
    if let Some(path) = out {
        std::fs::write(&path, serde_json::to_string_pretty(&all)?)?;
        println!("rounds written to {}", path.display());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let client = Client::from_env().await?;
    match cli.command {
        Command::Ls => {
            for (name, machines) in env::list_envs(&client).await? {
                println!("environment {name}: {machines} machines");
            }
            for (id, of, points) in env::list_cuts(&client).await? {
                println!("cut {id}: {points} points of {of}");
            }
        }
        Command::Capture { env, mode, gap_ms, lease_ms } => {
            let env = env::load_env(&client, &env).await?;
            let gap = Duration::from_millis(gap_ms);
            let (cut, times) = env::capture(&client, &env, mode.into(), gap, lease_ms, None).await?;
            println!(
                "cut {} of {}: {} points; held {} ms, captured in {} ms, let go in {} ms",
                cut.id,
                env.name,
                cut.points.len(),
                times.hold_ms,
                times.capture_ms,
                times.release_ms
            );
        }
        Command::Fork { cut, name } => {
            if env::load_env(&client, &name).await.is_ok() {
                bail!("there is an environment {name} already");
            }
            let cut = env::load_cut(&client, &cut).await?;
            let (env, started, wired) = env::fork(&client, &cut, &name).await?;
            println!(
                "environment {name}: {} machines from cut {} of {} (taken by {}), started in {started} ms, addresses set in {wired} ms",
                env.members.len(),
                cut.id,
                cut.env,
                cut.how
            );
            for member in &env.members {
                println!("  {} {} at {} as {}", member.name, member.machine, member.real, member.vip);
            }
        }
        Command::Destroy { env } => {
            if env::end(&client, &env).await? == 0 {
                bail!("there is no environment {env}");
            }
            println!("removed {env}");
        }
        Command::Forget { cut } => {
            let cut = env::load_cut(&client, &cut).await?;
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
                println!("  {} {} at {} as {}", member.name, member.machine, member.real, member.vip);
            }
        }
        Command::Ledger(Ledger::Up { name, nodes, via }) => {
            let via = reach(&client, &name, via).await?;
            let at = Instant::now();
            let env = ledger::up(&client, &name, nodes, via).await?;
            println!(
                "ledger {name}: {nodes} nodes up in {} s, reached by {}",
                at.elapsed().as_secs(),
                via.word()
            );
            for member in &env.members {
                println!("  {} {} at {} as {}", member.name, member.machine, member.real, member.vip);
            }
        }
        Command::Ledger(Ledger::Audit { env, resume }) => {
            let env = env::load_env(&client, &env).await?;
            let audit = ledger::audit(&client, &env).await?;
            println!("{}", serde_json::to_string_pretty(&audit)?);
            if resume {
                ledger::run(&client, &env, true).await?;
            }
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
        Command::Members { env } => {
            for member in env::load_env(&client, &env).await?.members {
                println!("{} {} {} {}", member.name, member.machine, member.vip, member.real);
            }
        }
    }
    Ok(())
}
