//! The few things `cut` does to one machine, over the virtax SDK.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio_stream::StreamExt;
use virtax::{Client, Ended, Exec, Machine, MachineId, Written};

/// How long a command in a machine may take. Everything `cut` runs in one is a few small commands;
/// a machine that has not answered by then is stuck, on a full pool for one, and waiting longer
/// would only hang the caller with it.
const ANSWER_WITHIN: Duration = Duration::from_secs(45);

/// Runs a shell script inside a machine and answers what it printed.
/// A script that exits with anything but 0 is an error that carries what it wrote.
pub async fn sh(client: &Client, machine: &MachineId, script: &str) -> Result<String> {
    match tokio::time::timeout(ANSWER_WITHIN, run(client, machine, script)).await {
        Ok(done) => done,
        Err(_) => bail!(
            "the machine {machine} did not answer a command within {} s",
            ANSWER_WITHIN.as_secs()
        ),
    }
}

async fn run(client: &Client, machine: &MachineId, script: &str) -> Result<String> {
    let mut written = client
        .machine(machine)
        .exec(Exec::new(["sh", "-c", script]), tokio_stream::empty())
        .await
        .with_context(|| format!("running a command in {machine}"))?;
    let (mut out, mut err, mut ended) = (Vec::new(), Vec::new(), None);
    while let Some(next) = written.next().await {
        match next? {
            Written::Output(bytes) => out.extend(bytes),
            Written::Errors(bytes) => err.extend(bytes),
            Written::Exited(how) => ended = Some(how),
            _ => {}
        }
    }
    match ended {
        Some(Ended::Code(0)) => Ok(String::from_utf8_lossy(&out).into_owned()),
        how => bail!(
            "a command in {machine} ended with {how:?}: {}{}",
            String::from_utf8_lossy(&err).trim(),
            String::from_utf8_lossy(&out).trim()
        ),
    }
}

/// Writes a whole file inside a machine.
pub async fn put(
    client: &Client,
    machine: &MachineId,
    path: &str,
    bytes: &[u8],
    mode: u32,
) -> Result<()> {
    let files = client.machine(machine).fs();
    let write = files.write(path, tokio_stream::once(bytes.to_vec()), Some(mode), None);
    match tokio::time::timeout(ANSWER_WITHIN, write).await {
        Ok(done) => done.with_context(|| format!("writing {path} in {machine}"))?,
        Err(_) => bail!(
            "the machine {machine} did not take {path} within {} s",
            ANSWER_WITHIN.as_secs()
        ),
    };
    Ok(())
}

/// Read an atomic state file over Virtax FS, without starting a shell.
/// Treat a truncated stream as a failed observation even if it contains JSON.
pub async fn state_file(client: &Client, machine: &MachineId, path: &str) -> Result<Vec<u8>> {
    let read = async {
        let mut response = client.machine(machine).fs().read(path, None, None).await?;
        let mut bytes = Vec::new();
        while let Some(next) = response.next().await {
            match next? {
                virtax::Read::Chunk(part) => {
                    if bytes.len() + part.len() > 4 * 1024 * 1024 {
                        bail!("oversized state file in {machine}");
                    }
                    bytes.extend(part);
                }
                virtax::Read::End { sent } if sent.get() == bytes.len() as u64 => return Ok(bytes),
                virtax::Read::End { .. } => break,
                _ => {}
            }
        }
        bail!("incomplete state file in {machine}")
    };
    tokio::time::timeout(ANSWER_WITHIN, read)
        .await
        .context("reading state file")?
}

/// The address virtax gave the machine's first net, and that net's name.
pub fn first_net(machine: &Machine) -> Result<(String, String)> {
    let net = machine
        .shape
        .nets()
        .next()
        .ok_or_else(|| anyhow!("the machine {} has no net", machine.id))?;
    let address = net
        .address
        .clone()
        .ok_or_else(|| anyhow!("the machine {} has no address yet", machine.id))?;
    Ok((address, net.name.clone()))
}

/// One call to cut's guest service in a machine.
///
/// With `patient`, a machine that does not answer yet is asked again for a while: a service given
/// to a machine starts a moment after the machine does.
pub async fn call<Q, A>(
    client: &Client,
    machine: &MachineId,
    operation: &str,
    request: &Q,
    patient: bool,
) -> Result<A>
where
    Q: prost::Message,
    A: prost::Message + Default,
{
    let method = format!("/cut.v1.Member/{operation}");
    let bytes = request.encode_to_vec();
    let mut tries = 0;
    loop {
        let once = async {
            let mut answers = client
                .machine(machine)
                .call(
                    cut_proto::SERVICE,
                    method.as_str(),
                    tokio_stream::once(bytes.clone()),
                )
                .await?;
            let answer = answers
                .next()
                .await
                .ok_or_else(|| anyhow!("the guest service gave no answer"))??;
            Ok::<_, anyhow::Error>(A::decode(answer.as_slice())?)
        };
        let done = match tokio::time::timeout(ANSWER_WITHIN, once).await {
            Ok(done) => done,
            Err(_) => Err(anyhow!("no answer within {} s", ANSWER_WITHIN.as_secs())),
        };
        match done {
            Ok(answer) => return Ok(answer),
            Err(error) if !patient || tries >= 60 => {
                return Err(error.context(format!("asking {machine} to {operation}")));
            }
            Err(_) => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }
}
