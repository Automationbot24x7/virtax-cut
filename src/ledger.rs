//! The ledger: an environment whose state says whether a cut of it was consistent.
//!
//! See `guest/ledger.py` for what a node does. Here: bringing one up, and auditing one.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures::future::try_join_all;
use serde::{Deserialize, Serialize};
use virtax::Client;

use crate::env::{self, Env, Via};
use crate::spec::{MemberSpec, Spec};
use crate::vx;

const IMAGE: &str = "docker.io/library/python:3.12-alpine";
const START: i64 = 1_000_000;
const WAIT: &str = "mkdir -p /cut/run && mount -t tmpfs -o size=4m tmpfs /cut/run; \
     while [ ! -f /cut/go ]; do sleep 0.1; done; exec python -u /cut/ledger.py";

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Sent {
    n: u64,
    total: i64,
    acked: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Received {
    n: u64,
    total: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Node {
    node: u32,
    control: String,
    balance: i64,
    out: BTreeMap<String, Sent>,
    #[serde(rename = "in")]
    inn: BTreeMap<String, Received>,
    errors: Vec<String>,
    accepted: usize,
    connected: usize,
    #[serde(default, skip_serializing)]
    probe: Probe,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Probe {
    id: String,
    links: BTreeMap<String, Gaps>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Gaps {
    samples: u64,
    wall_us: u64,
    mono_us: u64,
    backsteps: u64,
}

fn observations(nodes: &[Node], mark: &str) -> Option<BTreeMap<String, Gaps>> {
    let book = acked(nodes)?;
    if mark.is_empty() || nodes.iter().any(|node| node.probe.id != mark) {
        return None;
    }
    let mut result = BTreeMap::new();
    for (src, dst) in book.keys() {
        let sender = nodes.iter().find(|n| n.node == *src)?;
        let gaps = sender.probe.links.get(&dst.to_string())?;
        if gaps.samples == 0 {
            return None;
        }
        result.insert(format!("n{src}->n{dst}"), gaps.clone());
    }
    Some(result)
}

/// Start a fresh measurement window before each round. See at least two
/// acknowledgements per link before the first hold request.
pub async fn arm(client: &Client, env: &Env, mark: &str) -> Result<()> {
    try_join_all(
        env.members
            .iter()
            .map(|m| vx::put(client, &m.machine, "/cut/run/probe", mark.as_bytes(), 0o644)),
    )
    .await?;
    let at = std::time::Instant::now();
    loop {
        if observations(&read(client, env).await?, mark).is_some() {
            return Ok(());
        }
        if at.elapsed() > Duration::from_secs(15) {
            bail!("not all links carried acknowledgements before the round");
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

pub async fn gaps(client: &Client, env: &Env, mark: &str) -> Result<BTreeMap<String, Gaps>> {
    observations(&read(client, env).await?, mark).context("missing acknowledgement gap samples")
}

/// What an audit of a ledger found.
#[derive(Clone, Debug, Serialize)]
pub struct Audit {
    /// Raw counters let a reader recompute every balance and link delta.
    books: Vec<Node>,
    /// Every check passed.
    pub ok: bool,
    /// The transfers in flight landed before the audit gave up waiting.
    pub settled: bool,
    /// How far the balances are from adding up: money made (positive) or lost (negative).
    pub off_by: i64,
    /// Connections whose sender and receiver disagree about what crossed them.
    pub torn: Vec<String>,
    /// Members that lost a connection or opened one again.
    pub reconnected: Vec<String>,
    /// What the nodes themselves reported: resets, gaps, lines they could not read.
    pub errors: Vec<String>,
    /// Connections that never carried a transfer. Books nobody wrote in add up, and say nothing.
    pub idle: Vec<String>,
    /// Transfers sent, over all connections.
    pub transfers: u64,
}

/// Brings up a ledger of `nodes` machines as the environment `name`, and waits until every
/// connection has carried a transfer.
pub async fn up(client: &Client, name: &str, nodes: u32, via: Via, memory_mib: u64) -> Result<Env> {
    if !(2..=200).contains(&nodes) {
        bail!("a ledger has 2 to 200 nodes");
    }
    let spec = Spec {
        name: name.to_owned(),
        vnet: crate::spec::DEFAULT_VNET.to_owned(),
        members: (1..=nodes)
            .map(|node| MemberSpec {
                name: format!("n{node}"),
                image: IMAGE.to_owned(),
                cpus: 1,
                memory_mib,
                command: ["sh", "-c", WAIT].map(str::to_owned).to_vec(),
                args: Vec::new(),
                env: [("NODE", node), ("NODES", nodes)]
                    .map(|(name, value)| (name.to_owned(), value.to_string()))
                    .into(),
                workdir: None,
                files: BTreeMap::new(),
            })
            .collect(),
    };
    let env = env::up(client, &spec, via, std::path::Path::new(".")).await?;
    // The node's program is put in the machine rather than built into an image, and the node
    // waits for the word to start it.
    try_join_all(env.members.iter().map(|member| async move {
        let at = &member.machine;
        vx::put(client, at, "/cut/ledger.py", crate::LEDGER_PY, 0o644).await?;
        vx::put(client, at, "/cut/ctl", b"run\n", 0o644).await?;
        vx::put(client, at, "/cut/go", b"", 0o644).await
    }))
    .await?;
    let at = std::time::Instant::now();
    loop {
        // A node that has not started has no state to read yet.
        let state = read(client, &env).await;
        if state.as_ref().is_ok_and(|nodes| idle(nodes).is_empty()) {
            return Ok(env);
        }
        if at.elapsed() > Duration::from_secs(60) {
            let why = match state {
                Ok(nodes) => format!("no transfer has crossed {}", idle(&nodes).join(", ")),
                Err(error) => format!("{error:#}"),
            };
            bail!("{name} is up, but its nodes do not all talk after a minute: {why}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The connections over which no transfer has been sent and acknowledged.
fn idle(nodes: &[Node]) -> Vec<String> {
    let mut idle = Vec::new();
    for sender in nodes {
        for peer in nodes.iter().filter(|peer| peer.node != sender.node) {
            let sent = sender.out.get(&peer.node.to_string());
            if sent.is_none_or(|sent| sent.acked == 0) {
                idle.push(format!("n{}->n{}", sender.node, peer.node));
            }
        }
    }
    idle
}

/// Tells every node to send transfers, or to stop sending them.
pub async fn run(client: &Client, env: &Env, on: bool) -> Result<()> {
    let word: &[u8] = if on { b"run\n" } else { b"stop\n" };
    try_join_all(
        env.members
            .iter()
            .map(|member| vx::put(client, &member.machine, "/cut/ctl", word, 0o644)),
    )
    .await?;
    Ok(())
}

/// Gives one node a bug: from now on it adds one more than it was sent, and the books of the
/// environment are wrong for good. Something for `bisect` to find.
pub async fn fault(client: &Client, env: &Env, node: &str) -> Result<()> {
    let member = env
        .members
        .iter()
        .find(|member| member.name == node)
        .ok_or_else(|| anyhow!("{} has no member {node}", env.name))?;
    vx::put(client, &member.machine, "/cut/fault", b"", 0o644).await
}

type Acks = BTreeMap<(u32, u32), u64>;

/// Each ledger is a complete directed graph on n1..nN. Comparing a pair of
/// anonymous vectors can turn an absent or substituted peer into progress.
fn acked(nodes: &[Node]) -> Option<Acks> {
    let count = u32::try_from(nodes.len()).ok()?;
    if count < 2 {
        return None;
    }
    let mut book = BTreeMap::new();
    for node in nodes {
        if !(1..=count).contains(&node.node)
            || node.out.len() != nodes.len() - 1
            || node.inn.len() != nodes.len() - 1
        {
            return None;
        }
        for peer in 1..=count {
            if peer == node.node {
                continue;
            }
            let sent = node.out.get(&peer.to_string())?;
            node.inn.get(&peer.to_string())?;
            if sent.acked > sent.n || book.insert((node.node, peer), sent.acked).is_some() {
                return None;
            }
        }
    }
    Some(book)
}

fn progressed(first: &Option<Acks>, nodes: &[Node]) -> bool {
    let (Some(first), Some(now)) = (first, acked(nodes)) else {
        return false;
    };
    first.len() == now.len()
        && first
            .iter()
            .all(|(link, old)| now.get(link).is_some_and(|new| new > old))
}

/// How long until every connection of the ledger has carried something again: the time a hold
/// costs after it has ended, while TCP waits to send again what was dropped. `None` when some
/// connection stayed silent for 15 s, as torn ones do.
pub async fn talking_again(client: &Client, env: &Env) -> Result<Option<u64>> {
    let at = std::time::Instant::now();
    // A machine whose capture was not waited for may still be stopped for it, and answers nothing.
    let mut tries = 0;
    let mut first = loop {
        match read(client, env).await {
            Ok(nodes) => break acked(&nodes),
            Err(error) if tries >= 50 => return Err(error),
            Err(_) => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    loop {
        let now = read(client, env).await?;
        let ms = u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX);
        if ms > 15_000 {
            return Ok(None);
        }
        if progressed(&first, &now) {
            return Ok(Some(ms));
        }
        if first.is_none() {
            first = acked(&now);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn read(client: &Client, env: &Env) -> Result<Vec<Node>> {
    try_join_all(env.members.iter().map(|member| async move {
        let text = vx::state_file(client, &member.machine, "/cut/run/state.json").await?;
        serde_json::from_slice::<Node>(&text)
            .with_context(|| format!("reading the state of {}", member.name))
    }))
    .await
}

/// Whether every transfer sent has been received and acknowledged.
fn settled(nodes: &[Node]) -> bool {
    nodes.iter().all(|sender| {
        sender.out.iter().all(|(peer, sent)| {
            let received = nodes
                .iter()
                .find(|node| node.node.to_string() == *peer)
                .and_then(|receiver| receiver.inn.get(&sender.node.to_string()));
            sent.acked == sent.n && received.is_some_and(|received| received.n == sent.n)
        })
    })
}

/// Stops the transfers, waits for those in flight to land, and checks the books.
///
/// The nodes are left stopped: [`run`] starts them again.
pub async fn audit(client: &Client, env: &Env) -> Result<Audit> {
    let stop = format!("stop-{}", env::new_id()?);
    try_join_all(
        env.members
            .iter()
            .map(|member| vx::put(client, &member.machine, "/cut/ctl", stop.as_bytes(), 0o644)),
    )
    .await?;
    let stopped = |nodes: &[Node]| nodes.iter().all(|n| n.control == stop);
    let mut nodes = read(client, env).await?;
    let mut is_settled = stopped(&nodes) && settled(&nodes);
    // A torn environment never settles, so the wait has an end; a sound one settles in well under it.
    for _ in 0..40 {
        if is_settled {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        nodes = read(client, env).await?;
        is_settled = stopped(&nodes) && settled(&nodes);
    }
    if !stopped(&nodes) {
        bail!("not every ledger member acknowledged this stop request");
    }
    judge(&nodes, is_settled)
}

/// The books of a ledger whose transfers have stopped: do they add up?
fn judge(nodes: &[Node], is_settled: bool) -> Result<Audit> {
    let count = i64::try_from(nodes.len()).map_err(|_| anyhow!("too many nodes"))?;
    let off_by = nodes.iter().map(|node| node.balance).sum::<i64>() - START * count;
    let mut torn = Vec::new();
    let mut transfers = 0;
    for sender in nodes {
        for (peer, sent) in &sender.out {
            transfers += sent.n;
            let received = nodes
                .iter()
                .find(|node| node.node.to_string() == *peer)
                .and_then(|receiver| receiver.inn.get(&sender.node.to_string()));
            let same = received
                .is_some_and(|received| received.n == sent.n && received.total == sent.total);
            if !same {
                torn.push(format!(
                    "n{}->n{peer}: sent {} worth {}, received {} worth {}",
                    sender.node,
                    sent.n,
                    sent.total,
                    received.map_or(0, |received| received.n),
                    received.map_or(0, |received| received.total),
                ));
            }
        }
    }
    let others = nodes.len().saturating_sub(1);
    let reconnected: Vec<String> = nodes
        .iter()
        .filter(|node| node.accepted != others || node.connected != others)
        .map(|node| {
            format!(
                "n{}: accepted {} and opened {} connections, of {others} each",
                node.node, node.accepted, node.connected
            )
        })
        .collect();
    let mut errors: Vec<String> = nodes
        .iter()
        .flat_map(|node| {
            node.errors
                .iter()
                .map(move |error| format!("n{}: {error}", node.node))
        })
        .collect();
    if acked(nodes).is_none() {
        errors.push("incomplete or invalid directed graph of acknowledgements".to_owned());
    }
    for node in nodes {
        let expected = START + node.inn.values().map(|s| s.total).sum::<i64>()
            - node.out.values().map(|s| s.total).sum::<i64>();
        if node.balance != expected {
            errors.push(format!(
                "n{}: balance {}, local books imply {expected}",
                node.node, node.balance
            ));
        }
    }
    let idle = idle(nodes);
    Ok(Audit {
        books: nodes.to_vec(),
        ok: is_settled
            && off_by == 0
            && idle.is_empty()
            && torn.is_empty()
            && reconnected.is_empty()
            && errors.is_empty(),
        settled: is_settled,
        off_by,
        torn,
        reconnected,
        errors,
        idle,
        transfers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three nodes after `each` transfers of 10 on every connection, all landed.
    fn sound(each: u64) -> Vec<Node> {
        let worth = i64::try_from(each).unwrap() * 10;
        (1..=3u32)
            .map(|node| {
                let others = (1..=3u32).filter(|other| *other != node);
                Node {
                    node,
                    control: "stop-test".into(),
                    // What it sent to two peers it got back from the same two.
                    balance: START,
                    out: others
                        .clone()
                        .map(|peer| {
                            (
                                peer.to_string(),
                                Sent {
                                    n: each,
                                    total: worth,
                                    acked: each,
                                },
                            )
                        })
                        .collect(),
                    inn: others
                        .map(|peer| {
                            (
                                peer.to_string(),
                                Received {
                                    n: each,
                                    total: worth,
                                },
                            )
                        })
                        .collect(),
                    errors: Vec::new(),
                    accepted: 2,
                    connected: 2,
                    probe: Probe::default(),
                }
            })
            .collect()
    }

    #[test]
    fn measurements_need_a_fresh_sample_from_every_link() {
        let mut nodes = sound(4);
        for n in &mut nodes {
            n.probe.id = "round".into();
            for peer in n.out.keys() {
                n.probe.links.insert(
                    peer.clone(),
                    Gaps {
                        samples: 1,
                        ..Gaps::default()
                    },
                );
            }
        }
        assert_eq!(observations(&nodes, "round").unwrap().len(), 6);
        assert!(observations(&nodes, "last").is_none());
        nodes[0].probe.links.remove("2");
        assert!(observations(&nodes, "round").is_none());
    }

    #[test]
    fn empty_link_set_is_not_progress() {
        assert!(!progressed(&acked(&[]), &[]));
    }

    #[test]
    fn progress_is_measured_on_every_named_edge() {
        let mut now = sound(12);
        now.swap(0, 2);
        assert!(progressed(&acked(&sound(10)), &now));
        now[0].out.get_mut("2").unwrap().acked = 10;
        assert!(!progressed(&acked(&sound(10)), &now));
        now[0].out.get_mut("2").unwrap().acked = 13;
        assert!(!progressed(&acked(&sound(10)), &now));
    }

    #[test]
    fn replacing_a_peer_is_not_progress() {
        let mut now = sound(11);
        let old = now[0].out.remove("2").unwrap();
        now[0].out.insert("4".into(), old);
        assert!(!progressed(&acked(&sound(10)), &now));
    }

    #[test]
    fn a_received_link_without_its_sender_fails() {
        let mut now = sound(11);
        now[0].inn.insert("4".into(), Received { n: 1, total: 10 });
        assert!(!judge(&now, settled(&now)).is_ok_and(|audit| audit.ok));
    }

    #[test]
    fn a_one_member_ledger_cannot_prove_a_network() {
        let mut only = sound(1).remove(0);
        only.out.clear();
        only.inn.clear();
        only.accepted = 0;
        only.connected = 0;
        assert!(!judge(&[only], true).is_ok_and(|audit| audit.ok));
    }

    #[test]
    fn equal_and_opposite_balance_errors_do_not_cancel() {
        let mut nodes = sound(500);
        nodes[0].balance += 1;
        nodes[1].balance -= 1;
        assert!(!judge(&nodes, true).unwrap().ok);
    }

    #[test]
    fn stale_running_books_cannot_answer_a_stop_request() {
        let mut raw: serde_json::Value = serde_json::json!({
            "node":1,"balance":1000000,"out":{},"in":{},"accepted":0,"connected":0,"errors":[]
        });
        // A snapshot without a stop receipt is not evidence of settlement.
        assert!(serde_json::from_value::<Node>(raw.take()).is_err());
    }

    #[test]
    fn sound_books_pass() {
        let nodes = sound(500);
        assert!(settled(&nodes));
        let audit = judge(&nodes, true).unwrap();
        assert!(audit.ok, "{audit:?}");
        assert_eq!(audit.transfers, 6 * 500);
    }

    #[test]
    fn books_nobody_wrote_in_prove_nothing() {
        let audit = judge(&sound(0), true).unwrap();
        assert_eq!(audit.off_by, 0);
        assert_eq!(audit.idle.len(), 6);
        assert!(!audit.ok);
    }

    /// What a torn cut looks like: the receiver's point holds transfers the sender's point
    /// never sent.
    #[test]
    fn a_receiver_ahead_of_its_sender_is_torn() {
        let mut nodes = sound(500);
        let received = nodes[1].inn.get_mut("1").unwrap();
        received.n += 7;
        received.total += 70;
        nodes[1].balance += 70;
        assert!(!settled(&nodes));
        let audit = judge(&nodes, false).unwrap();
        assert!(!audit.ok);
        assert_eq!(audit.off_by, 70, "money that was never sent");
        assert_eq!(audit.torn.len(), 1);
        assert!(audit.torn[0].starts_with("n1->n2"), "{:?}", audit.torn);
    }

    #[test]
    fn a_transfer_in_flight_is_not_settled() {
        let mut nodes = sound(500);
        let sent = nodes[0].out.get_mut("2").unwrap();
        sent.n += 1;
        sent.total += 10;
        nodes[0].balance -= 10;
        assert!(!settled(&nodes), "sent and not yet received");
    }

    #[test]
    fn a_reconnection_fails_the_audit_even_when_the_money_adds_up() {
        let mut nodes = sound(500);
        nodes[2].accepted = 3;
        let audit = judge(&nodes, true).unwrap();
        assert!(!audit.ok);
        assert_eq!(audit.off_by, 0);
        assert_eq!(audit.reconnected.len(), 1);
    }

    #[test]
    fn a_node_that_reported_an_error_fails_the_audit() {
        let mut nodes = sound(500);
        nodes[0]
            .errors
            .push("in from 2: ConnectionResetError".to_owned());
        assert!(!judge(&nodes, true).unwrap().ok);
    }

    #[test]
    fn books_that_did_not_settle_fail_even_if_they_add_up() {
        assert!(!judge(&sound(500), false).unwrap().ok);
    }
}
