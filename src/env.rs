//! Environments and cuts.
//!
//! An environment is a set of machines that talk to each other by virtual
//! addresses. A cut is one point of every machine of an environment, taken so
//! that together they are a state the environment could really have been in.
//! Nothing is kept outside the cluster: what belongs together is found again
//! by the labels on the machines and the points.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use futures::future::{join_all, try_join_all};
use virtax::{
    Arrival, Bytes, Client, Machine, MachineId, Net, NetworkId, Phase, PointId, RemoveDisks, Size,
    UsesService,
};

use cut_proto::member::{
    HoldAnswer, HoldRequest, ReleaseAnswer, ReleaseRequest, WireAnswer, WireRequest,
};

use crate::spec::Spec;
use crate::vx;

pub const L_ENV: &str = "cut-env";
pub const L_VIP: &str = "cut-vip";
pub const L_MEMBER: &str = "cut-member";
pub const L_VNET: &str = "cut-vnet";
pub const L_CUT: &str = "cut-id";
pub const L_HOW: &str = "cut-how";
pub const L_VIA: &str = "cut-via";
/// On the points of a cut that a proof run took for itself, to be removed with it.
pub const L_FOR: &str = "cut-for";
/// When a cut was taken, in milliseconds since 1970: what puts the cuts of an environment in order.
pub const L_AT: &str = "cut-at";
/// How many points the cut has.
pub const L_OF: &str = "cut-of";
/// Put on the points last, once every member was found to have been held to the end. A cut without
/// it was ended halfway, and is not forked.
pub const L_DONE: &str = "cut-done";

const CUTNET: &str = "/cut/cutnet.sh";

#[derive(Clone, Debug)]
pub struct Member {
    /// What the member is called within its environment; the same in every fork.
    pub name: String,
    pub machine: MachineId,
    /// The address the other members know it by; the same in every fork.
    pub vip: String,
    /// The address virtax gave it; different in every fork.
    pub real: String,
    pub network: NetworkId,
}

/// How `cut` reaches into a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// By running `nft` and `ip` in the machine, which its image must then have.
    Exec,
    /// Through cut's guest service, which virtax puts in the machine and which brings its own tools.
    Service,
}

impl Via {
    pub fn word(self) -> &'static str {
        match self {
            Self::Exec => "exec",
            Self::Service => "service",
        }
    }

    fn of(labels: &std::collections::BTreeMap<String, String>) -> Self {
        match labels.get(L_VIA).map(String::as_str) {
            Some("service") => Self::Service,
            _ => Self::Exec,
        }
    }
}

/// How long a member stays held when nobody lets it go: longer than any cut takes, short enough
/// that a caller that died does not leave an environment silent.
pub const LEASE_MS: u32 = 60_000;

#[derive(Clone, Debug)]
pub struct Env {
    pub name: String,
    pub via: Via,
    /// The block the virtual addresses are in, such as 10.200.0.0/24.
    pub vnet: String,
    pub members: Vec<Member>,
}

#[derive(Clone, Debug)]
pub struct CutPoint {
    pub member: String,
    pub vip: String,
    pub point: PointId,
}

#[derive(Clone, Debug)]
pub struct Cut {
    pub id: String,
    /// When it was taken, in milliseconds since 1970; 0 when its points do not say.
    pub at: u64,
    pub via: Via,
    pub env: String,
    pub vnet: String,
    pub how: String,
    /// Every point is there, and the cut was found sound when it was taken.
    pub done: bool,
    pub points: Vec<CutPoint>,
}

/// How the points of a cut are taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// Hold every member's traffic to the others, capture them all, let go.
    Cut,
    /// Capture one after the other, waiting for each point: what a script around
    /// `vx machine capture --wait` does.
    Naive,
    /// Ask for every capture one after the other without waiting for any: as close together as
    /// captures get without holding anything.
    Burst,
    /// Pause one after the other, capture them all, resume.
    Pause,
}

impl How {
    pub fn word(self) -> &'static str {
        match self {
            Self::Cut => "cut",
            Self::Naive => "naive",
            Self::Burst => "burst",
            Self::Pause => "pause",
        }
    }
}

/// What one capture took, in milliseconds.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct CaptureTimes {
    pub hold_ms: u64,
    pub capture_ms: u64,
    pub release_ms: u64,
}

fn ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn member_of(machine: &Machine) -> Result<Member> {
    let (real, _) = vx::first_net(machine)?;
    let network = machine
        .shape
        .nets()
        .next()
        .map(|net| net.network.clone())
        .ok_or_else(|| anyhow!("the machine {} has no net", machine.id))?;
    let label = |key: &str| {
        machine
            .labels
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow!("the machine {} has no label {key}", machine.id))
    };
    Ok(Member {
        name: label(L_MEMBER)?,
        machine: machine.id.clone(),
        vip: label(L_VIP)?,
        real,
        network,
    })
}

/// The environment of that name, from the labels of the machines in the cluster.
pub async fn load_env(client: &Client, name: &str) -> Result<Env> {
    let machines = client.machines().list().await?;
    let mine: Vec<&Machine> = machines
        .iter()
        .filter(|machine| machine.labels.get(L_ENV).map(String::as_str) == Some(name))
        .collect();
    let Some(first) = mine.first() else {
        bail!("no machine in the cluster is labelled {L_ENV}={name}");
    };
    if let Some(off) = mine.iter().find(|machine| machine.phase != Phase::Running) {
        bail!(
            "the machine {} of {name} is {}, and a cut needs every member running",
            off.id,
            off.phase
        );
    }
    let vnet = first
        .labels
        .get(L_VNET)
        .cloned()
        .ok_or_else(|| anyhow!("the machine {} has no label {L_VNET}", first.id))?;
    let mut members = mine
        .iter()
        .map(|machine| member_of(machine))
        .collect::<Result<Vec<_>>>()?;
    members.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Env {
        name: name.to_owned(),
        via: Via::of(&first.labels),
        vnet,
        members,
    })
}

/// The names of the environments in the cluster, with how many machines each has.
pub async fn list_envs(client: &Client) -> Result<Vec<(String, usize)>> {
    let mut seen: Vec<(String, usize)> = Vec::new();
    for machine in client.machines().list().await? {
        if let Some(name) = machine.labels.get(L_ENV) {
            match seen.iter_mut().find(|(known, _)| known == name) {
                Some((_, count)) => *count += 1,
                None => seen.push((name.clone(), 1)),
            }
        }
    }
    seen.sort();
    Ok(seen)
}

/// The cut of that id, from the labels of the points in the cluster.
pub async fn load_cut(client: &Client, id: &str) -> Result<Cut> {
    let points = client.points().list().await?;
    let mine: Vec<_> = points
        .iter()
        .filter(|point| point.labels.get(L_CUT).map(String::as_str) == Some(id))
        .collect();
    let Some(first) = mine.first() else {
        bail!("no point in the cluster is labelled {L_CUT}={id}");
    };
    let label = |point: &virtax::Point, key: &str| {
        point
            .labels
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow!("the point {} has no label {key}", point.id))
    };
    let mut cut = Cut {
        id: id.to_owned(),
        at: first.labels.get(L_AT).and_then(|at| at.parse().ok()).unwrap_or(0),
        via: Via::of(&first.labels),
        env: label(first, L_ENV)?,
        vnet: label(first, L_VNET)?,
        how: label(first, L_HOW)?,
        done: mine.iter().all(|point| point.labels.contains_key(L_DONE))
            && first.labels.get(L_OF).and_then(|of| of.parse().ok()) == Some(mine.len()),
        points: Vec::new(),
    };
    for point in mine {
        cut.points.push(CutPoint {
            member: label(point, L_MEMBER)?,
            vip: label(point, L_VIP)?,
            point: point.id.clone(),
        });
    }
    cut.points.sort_by(|a, b| a.member.cmp(&b.member));
    Ok(cut)
}

/// The cuts in the cluster, oldest first: when each was taken, its id, the environment it is of and
/// how many points it has.
pub async fn list_cuts(client: &Client) -> Result<Vec<(u64, String, String, usize)>> {
    let mut seen: Vec<(u64, String, String, usize)> = Vec::new();
    for point in client.points().list().await? {
        if let (Some(id), Some(env)) = (point.labels.get(L_CUT), point.labels.get(L_ENV)) {
            let at = point.labels.get(L_AT).and_then(|at| at.parse().ok()).unwrap_or(0);
            match seen.iter_mut().find(|(_, known, _, _)| known == id) {
                Some((_, _, _, count)) => *count += 1,
                None => seen.push((at, id.clone(), env.clone(), 1)),
            }
        }
    }
    seen.sort();
    Ok(seen)
}

/// Puts the address layer on one member, or moves it to new real addresses, and leaves it held.
///
/// A member of a fork wakes with the maps of the environment it was captured in. Those name machines
/// of another network, which nothing here can reach, and a member captured by a cut also wakes held;
/// either way it has said nothing to anyone before this runs.
async fn wire(client: &Client, env: &Env, member: &Member, holder: &str) -> Result<bool> {
    let peers: Vec<String> = env
        .members
        .iter()
        .filter(|other| other.name != member.name)
        .map(|other| format!("{}={}", other.vip, other.real))
        .collect();
    if env.via == Via::Service {
        let request = WireRequest {
            vnet: env.vnet.clone(),
            vip: member.vip.clone(),
            real: member.real.clone(),
            peers: env
                .members
                .iter()
                .filter(|other| other.name != member.name)
                .map(|other| (other.vip.clone(), other.real.clone()))
                .collect(),
            holder: holder.to_owned(),
        };
        let answer: WireAnswer = vx::call(client, &member.machine, "Wire", &request, true).await?;
        return Ok(answer.was_held);
    }
    // Whether the member was held when this began is said first: a member of a fork must have been,
    // if its point was taken by a cut.
    let script = format!(
        "nft list table ip cuthold >/dev/null 2>&1 && echo held || echo free; \
         sh {CUTNET} {} {} {} '{}' {holder}",
        env.vnet,
        member.vip,
        member.real,
        peers.join(" ")
    );
    let said = vx::sh(client, &member.machine, &script).await?;
    Ok(said.lines().next() == Some("held"))
}

/// The disk an image's machines are copied from, made the first time the image is used.
async fn image_disk(client: &Client, image: &str) -> Result<virtax::DiskId> {
    let name = format!("cut-image-{image}");
    let disk = match client.disks().list().await?.into_iter().find(|disk| disk.name == name) {
        Some(disk) => client.disk(&disk.id).ready().await?,
        None => client.disks().from_image(image).name(name.as_str()).wait().await?,
    };
    Ok(disk.id)
}

/// Brings up the environment a file describes: its machines on a network of their own, each with
/// its virtual address, and their commands started.
///
/// The members start before they can reach each other, and the address layer follows a moment
/// later, so a member's program must be one that tries again when a peer is not there yet. Every
/// program that talks over a network is.
pub async fn up(client: &Client, spec: &Spec, via: Via, beside: &std::path::Path) -> Result<Env> {
    let addresses = spec.addresses()?;
    room_for(client, spec.members.len(), "the environment").await?;
    // One disk for each image, however many members use it; made one after the other, so that
    // two members with the same image do not both make it.
    let mut disks = std::collections::BTreeMap::new();
    for member in &spec.members {
        if !disks.contains_key(&member.image) {
            disks.insert(member.image.clone(), image_disk(client, &member.image).await?);
        }
    }
    let network = client.networks().create().name(spec.name.as_str()).await?;
    // All of them to their end, not only to the first that fails: a machine still being made when the
    // others are removed would be left behind.
    let started = join_all(spec.members.iter().map(|member| {
        let (disks, addresses, network) = (&disks, &addresses, &network.id);
        async move {
            let member = spec.filled(member)?;
            let vip = addresses[&member.name].clone();
            let boot = client.disk(&disks[&member.image]).copy().wait().await?;
            let mut create = client
                .machines()
                .create_oci(&boot.id, Size::new(member.cpus, Bytes::mib(member.memory_mib)))
                .name(format!("{}-{}", spec.name, member.name))
                .label(L_ENV, spec.name.as_str())
                .label(L_VIA, via.word())
                .label(L_VNET, spec.vnet.as_str())
                .label(L_MEMBER, member.name.as_str())
                .label(L_VIP, vip.as_str())
                .net(Net::new("eth0", network));
            if via == Via::Service {
                create = create.service(UsesService::new(cut_proto::SERVICE));
            }
            // virtax keeps the image's arguments when only the command is replaced, which would
            // hand `etcd --name=n1` the image's own `etcd` as one more argument. A command given
            // here is the whole command, as it is wherever images are run: its first word is the
            // program and the rest take the place of the image's arguments.
            let (program, rest) = match member.command.split_first() {
                Some((program, rest)) => (Some(program), rest),
                None => (None, &[][..]),
            };
            if let Some(program) = program {
                create = create.command([program.as_str()]);
            }
            let args: Vec<&str> = rest.iter().chain(&member.args).map(String::as_str).collect();
            if !args.is_empty() {
                create = create.args(args);
            }
            for (name, value) in &member.env {
                create = create.env(name.as_str(), value.as_str());
            }
            if let Some(workdir) = &member.workdir {
                create = create.workdir(workdir.as_str());
            }
            let arrival = create.wait().await?;
            let Arrival::Arrived(machine) = arrival else {
                bail!("{} did not start: {arrival:?}", member.name);
            };
            for (path, file) in &member.files {
                let bytes = std::fs::read(beside.join(file))
                    .map_err(|error| anyhow!("reading {file} for {}: {error}", member.name))?;
                vx::put(client, &machine.id, path, &bytes, 0o755).await?;
            }
            let (real, _) = vx::first_net(&machine)?;
            Ok(Member {
                name: member.name,
                machine: machine.id,
                vip,
                real,
                network: network.clone(),
            })
        }
    }))
    .await
    .into_iter()
    .collect::<Result<Vec<_>>>();
    let wired = async {
        let env = Env {
            name: spec.name.clone(),
            via,
            vnet: spec.vnet.clone(),
            members: started?,
        };
        if via == Via::Exec {
            try_join_all(env.members.iter().map(|member| {
                vx::put(client, &member.machine, "/cut/cutnet.sh", crate::CUTNET_SH, 0o755)
            }))
            .await?;
        }
        wire_all(client, &env, false).await?;
        Ok::<_, anyhow::Error>(env)
    }
    .await;
    if wired.is_err() {
        // Half an environment is of no use and would be in the way of the next try.
        let _ = end(client, &spec.name).await;
        let _ = client.network(&network.id).remove().await;
    }
    wired
}

/// Puts the address layer on every member of an environment, then lets them all talk.
///
/// In two steps on purpose. Each member is held while its maps change and stays held until every
/// member has the new ones: a member let go early would reach a peer that does not know its new
/// address yet, and the peer's kernel would answer the stranger with a reset.
///
/// With `woke_held`, every member must have been held when this began, as the members of a fork of
/// a cut are. One that was not means the cut let go before the point was taken, so the fork may be
/// of a state that never was: it is ended here rather than handed over.
pub async fn wire_all(client: &Client, env: &Env, woke_held: bool) -> Result<()> {
    let holder = new_id();
    let held =
        try_join_all(env.members.iter().map(|member| wire(client, env, member, &holder))).await?;
    if woke_held {
        let free: Vec<&str> = env
            .members
            .iter()
            .zip(&held)
            .filter(|(_, held)| !**held)
            .map(|(member, _)| member.name.as_str())
            .collect();
        if !free.is_empty() {
            bail!(
                "{} of {} woke without the hold of its cut: the cut is not sound",
                free.join(", "),
                env.name
            );
        }
    }
    try_join_all(env.members.iter().map(|member| release(client, env.via, member, &holder)))
        .await?;
    Ok(())
}

/// Lets every member of an environment go, whoever holds it: for one left silent by a caller that
/// died, where there is no guest service whose lease would end it.
pub async fn let_go(client: &Client, env: &Env) -> Result<()> {
    try_join_all(env.members.iter().map(|member| release(client, env.via, member, ""))).await?;
    Ok(())
}

/// Stops a member's packets to the other members before they leave it.
///
/// What it has sent by then, the others may or may not have received: TCP sends it again. What it
/// sends from now on reaches no one, so no member's point can hold something another's has not sent.
///
/// The hold is the holder's alone: another's is an error, not something to share. Two cuts that did
/// would each let go of members the other still counts on.
async fn hold(
    client: &Client,
    env: &Env,
    member: &Member,
    lease_ms: u32,
    holder: &str,
) -> Result<()> {
    if env.via == Via::Service {
        let request = HoldRequest { lease_ms, holder: holder.to_owned() };
        let _: HoldAnswer = vx::call(client, &member.machine, "Hold", &request, false).await?;
        return Ok(());
    }
    let script = format!(
        // `create` fails when the table is there: then the member is held already.
        "nft -f - <<EOF\n\
         create table ip cuthold\n\
         add chain ip cuthold by_{holder}\n\
         add chain ip cuthold out {{ type filter hook output priority -350; policy accept; }}\n\
         add rule ip cuthold out ip daddr {} drop\nEOF",
        env.vnet
    );
    vx::sh(client, &member.machine, &script).await.with_context(|| {
        format!(
            "holding {}: another cut of it is being taken, or one was ended halfway \
             (then: vx-cut let-go {})",
            member.name, env.name
        )
    })?;
    Ok(())
}

/// Lets a member's packets to the other members leave it again.
///
/// A machine is paused for a moment around its capture, and a command sent to it then is refused.
/// Letting go matters too much to fail on that, so this waits for the machine and tries again.
///
/// Answers whether the hold was the holder's until now. That is what makes a cut trustworthy: a
/// member found free was let go by something else, its lease running out for one, and may have
/// spoken while the others were being captured. Another's hold is left as it is; with no holder
/// given, any is ended.
async fn release(client: &Client, via: Via, member: &Member, holder: &str) -> Result<bool> {
    let mine = if holder.is_empty() {
        "nft list table ip cuthold".to_owned()
    } else {
        format!("nft list chain ip cuthold by_{holder}")
    };
    let script = format!(
        "if {mine} >/dev/null 2>&1; then nft delete table ip cuthold && echo held; else echo no; fi"
    );
    let mut tries = 0;
    loop {
        client.machine(&member.machine).until(Phase::Running).await?;
        let done = match via {
            Via::Exec => vx::sh(client, &member.machine, &script)
                .await
                .map(|said| said.trim() == "held"),
            Via::Service => vx::call::<_, ReleaseAnswer>(
                client,
                &member.machine,
                "Release",
                &ReleaseRequest { holder: holder.to_owned() },
                false,
            )
            .await
            .map(|answer| answer.was_held),
        };
        match done {
            Ok(was_held) => return Ok(was_held),
            Err(error) if tries >= 50 => {
                return Err(error.context(format!("letting {} go", member.name)));
            }
            Err(_) => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

/// A time of day as people read it, in UTC.
pub fn clock(at_ms: u64) -> String {
    let seconds = at_ms / 1000;
    format!("{:02}:{:02}:{:02}", seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
}

/// The finished cuts of an environment that were taken to be kept, oldest first.
pub async fn cuts_of(client: &Client, env: &str) -> Result<Vec<Cut>> {
    let mut ids: Vec<String> = Vec::new();
    for point in client.points().list().await? {
        let is = |key: &str, value: &str| point.labels.get(key).map(String::as_str) == Some(value);
        // Not the ones a proof run takes for itself and removes again.
        if is(L_ENV, env) && !point.labels.contains_key(L_FOR) {
            if let Some(id) = point.labels.get(L_CUT) {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
        }
    }
    let mut cuts = Vec::new();
    for id in ids {
        cuts.push(load_cut(client, &id).await?);
    }
    cuts.retain(|cut| cut.done);
    cuts.sort_by_key(|cut| cut.at);
    Ok(cuts)
}

fn new_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{:010x}", nanos & 0xff_ffff_ffff)
}

async fn capture_one(
    client: &Client,
    env: &Env,
    member: &Member,
    (id, at): (&str, u64),
    how: How,
    purpose: Option<&str>,
) -> Result<CutPoint> {
    let mut asked = client
        .machine(&member.machine)
        .capture()
        .name(format!("{}-{}-{id}", env.name, member.name))
        .label(L_CUT, id)
        .label(L_AT, at.to_string().as_str())
        .label(L_OF, env.members.len().to_string().as_str())
        .label(L_ENV, env.name.as_str())
        .label(L_VNET, env.vnet.as_str())
        .label(L_MEMBER, member.name.as_str())
        .label(L_VIP, member.vip.as_str())
        .label(L_HOW, how.word())
        .label(L_VIA, env.via.word());
    if let Some(purpose) = purpose {
        asked = asked.label(L_FOR, purpose);
    }
    // Wait for the point to be ready, not only asked for: the call that asks for a capture answers
    // before the machine has been stopped and marked, and a hold let go in between would not be in
    // the point. Only a burst does not wait, since not waiting is what it is.
    let point = if how == How::Burst {
        asked.await?
    } else {
        asked.wait().await?
    };
    Ok(CutPoint {
        member: member.name.clone(),
        vip: member.vip.clone(),
        point: point.id,
    })
}

/// Refuses to go on when the pool has too little room for a copy of the environment.
///
/// A machine whose disk finds no room in the pool does not fail: it waits, and everything that
/// talks to it waits with it. So the room is checked before anything is started, where there is
/// still a plain error to give.
pub async fn room_for(client: &Client, members: usize, what: &str) -> Result<()> {
    const EACH: u64 = 512 * 1024 * 1024;
    let pool = client.pool().await?;
    let free: u64 = pool
        .volumes
        .iter()
        .map(|volume| volume.size.get().saturating_sub(volume.used.get()))
        .sum::<u64>()
        .saturating_sub(pool.reserve.get());
    let need = EACH * u64::try_from(members).unwrap_or(u64::MAX);
    if free < need {
        bail!(
            "the pool has {} MiB free beyond what it keeps back, and {what} needs about {} MiB: \
             remove forks and cuts that are no longer needed",
            free / (1024 * 1024),
            need / (1024 * 1024)
        );
    }
    Ok(())
}

/// Takes one point of every member of an environment.
///
/// `gap` is waited between one member's capture and the next when they are taken one after the other;
/// it stands for whatever makes that take long in real use: more machines, more memory, a busy API.
///
/// All or nothing: when anything goes wrong the points taken so far are removed. Should this program
/// die on the way, they stay, but without the label that says the cut was finished, and are not
/// forked.
pub async fn capture(
    client: &Client,
    env: &Env,
    how: How,
    gap: Duration,
    lease_ms: u32,
    purpose: Option<&str>,
) -> Result<(Cut, CaptureTimes)> {
    room_for(client, env.members.len(), "a cut").await?;
    let id = new_id();
    let when = now_ms();
    let taking = Taking { client, env, id: &id, when, how, gap, purpose };
    let mut points = Vec::new();
    let taken = match how {
        How::Cut => taking.held(lease_ms, &mut points).await,
        How::Naive | How::Burst => taking.in_turn(&mut points).await,
        How::Pause => taking.paused(&mut points).await,
    };
    let sealed = match taken {
        Ok(times) => seal(client, &points).await.map(|()| times),
        Err(error) => Err(error),
    };
    let times = match sealed {
        Ok(times) => times,
        Err(error) => {
            // Points that cannot be vouched for are worse than none: someone would fork them.
            join_all(points.iter().map(|of| async move {
                client.point(&of.point).ready().await.ok();
                client.point(&of.point).remove().await
            }))
            .await;
            return Err(error);
        }
    };
    let cut = Cut {
        id,
        at: when,
        via: env.via,
        env: env.name.clone(),
        vnet: env.vnet.clone(),
        how: how.word().to_owned(),
        done: true,
        points,
    };
    Ok((cut, times))
}

/// Marks the points of a cut as a whole that can be forked.
async fn seal(client: &Client, points: &[CutPoint]) -> Result<()> {
    try_join_all(points.iter().map(|of| async move {
        let point = client.point(&of.point);
        // An update gives a point exactly the labels it names, so it names those it has as well.
        let mut labels = point.get().await?.labels;
        labels.insert(L_DONE.to_owned(), "yes".to_owned());
        point.update().labels(labels).await?;
        Ok::<_, anyhow::Error>(())
    }))
    .await
    .context("marking the cut as finished")?;
    Ok(())
}

/// A cut being taken. Each way of taking it adds to `points` as it goes, so that what there is when
/// it fails can be removed.
struct Taking<'a> {
    client: &'a Client,
    env: &'a Env,
    id: &'a str,
    when: u64,
    how: How,
    gap: Duration,
    purpose: Option<&'a str>,
}

impl Taking<'_> {
    async fn one(&self, member: &Member) -> Result<CutPoint> {
        capture_one(self.client, self.env, member, (self.id, self.when), self.how, self.purpose)
            .await
            .with_context(|| format!("capturing {}", member.name))
    }

    /// One member after the other, with the gap in between.
    async fn each(&self, points: &mut Vec<CutPoint>) -> Result<()> {
        for (nth, member) in self.env.members.iter().enumerate() {
            if nth > 0 {
                tokio::time::sleep(self.gap).await;
            }
            points.push(self.one(member).await?);
        }
        Ok(())
    }

    async fn in_turn(&self, points: &mut Vec<CutPoint>) -> Result<CaptureTimes> {
        let at = Instant::now();
        self.each(points).await?;
        Ok(CaptureTimes { capture_ms: ms(at), ..CaptureTimes::default() })
    }

    async fn paused(&self, points: &mut Vec<CutPoint>) -> Result<CaptureTimes> {
        let mut times = CaptureTimes::default();
        let machine = |member: &Member| self.client.machine(&member.machine);
        let taken = async {
            let at = Instant::now();
            for (nth, member) in self.env.members.iter().enumerate() {
                if nth > 0 {
                    tokio::time::sleep(self.gap).await;
                }
                machine(member).pause().wait().await?;
            }
            times.hold_ms = ms(at);
            let at = Instant::now();
            for member in &self.env.members {
                points.push(self.one(member).await?);
            }
            times.capture_ms = ms(at);
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let at = Instant::now();
        // Whether or not it worked, none stays paused.
        let resumed =
            join_all(self.env.members.iter().map(|member| machine(member).resume().wait())).await;
        times.release_ms = ms(at);
        taken?;
        resumed.into_iter().collect::<Result<Vec<_>, _>>()?;
        Ok(times)
    }

    /// The way this program is for: hold every member, capture them, let go.
    async fn held(&self, lease_ms: u32, points: &mut Vec<CutPoint>) -> Result<CaptureTimes> {
        let (client, env, holder) = (self.client, self.env, self.id);
        let let_go = || join_all(env.members.iter().map(|member| release(client, env.via, member, holder)));
        let mut times = CaptureTimes::default();
        let at = Instant::now();
        // Every hold is waited for, so that when one fails the others can be undone: a cut that could
        // not start must not leave half the environment silent. Members held by another are left so.
        let held =
            join_all(env.members.iter().map(|member| hold(client, env, member, lease_ms, holder)))
                .await;
        if let Some(error) = held.into_iter().find_map(Result::err) {
            let_go().await;
            return Err(error.context("holding the environment"));
        }
        times.hold_ms = ms(at);
        let at = Instant::now();
        // Held, the members can be captured in any order and over any length of time. One by one
        // with the gap when a gap is asked for, to show exactly that; all at once otherwise.
        let taken = if self.gap.is_zero() {
            let mut failed = Ok(());
            for point in join_all(env.members.iter().map(|member| self.one(member))).await {
                match point {
                    Ok(point) => points.push(point),
                    Err(error) => failed = Err(error),
                }
            }
            failed
        } else {
            self.each(points).await
        };
        times.capture_ms = ms(at);
        let at = Instant::now();
        // Let go whether or not every capture worked: a failed cut must not leave the environment
        // unable to talk.
        let released = let_go().await;
        times.release_ms = ms(at);
        taken?;
        let mut slipped = Vec::new();
        for (member, released) in env.members.iter().zip(released) {
            let was_held = released.context("letting the environment go after its capture")?;
            if !was_held {
                slipped.push(member.name.as_str());
            }
        }
        if !slipped.is_empty() {
            bail!(
                "{} was no longer held when the captures were done, so the points are not one \
                 moment and were removed: the captures took longer than a hold lasts \
                 ({lease_ms} ms), or something else let go",
                slipped.join(", ")
            );
        }
        Ok(times)
    }
}

async fn fork_one(
    client: &Client,
    cut: &Cut,
    of: &CutPoint,
    name: &str,
    network: &NetworkId,
) -> Result<Member> {
    let point = client.point(&of.point).ready().await?;
    let net = point
        .shape
        .nets()
        .next()
        .map(|net| net.name.clone())
        .ok_or_else(|| anyhow!("the point {} has no net", point.id))?;
    let boot = client.point(&of.point).boot_disk().await?;
    let arrival = client
        .machines()
        .create_from_point(&of.point, &boot.id)
        .name(format!("{name}-{}", of.member))
        .label(L_ENV, name)
        .label(L_VNET, cut.vnet.as_str())
        .label(L_MEMBER, of.member.as_str())
        .label(L_VIP, of.vip.as_str())
        .label(L_VIA, cut.via.word())
        .net(Net::new(net, network))
        .wait()
        .await?;
    let Arrival::Arrived(machine) = arrival else {
        bail!("the fork of {} did not start: {arrival:?}", of.member);
    };
    let (real, _) = vx::first_net(&machine)?;
    Ok(Member {
        name: of.member.clone(),
        machine: machine.id,
        vip: of.vip.clone(),
        real,
        network: network.clone(),
    })
}

/// Starts a whole new environment from a cut, on a network of its own, beside whatever else runs.
///
/// Every member gets a new real address, since virtax gives no address twice in a cluster. The
/// virtual addresses are the cut's, so what the members had open to each other carries on.
pub async fn fork(client: &Client, cut: &Cut, name: &str) -> Result<(Env, u64, u64)> {
    if !cut.done {
        bail!(
            "cut {} was never finished, so nothing says its points are one moment: \
             remove it with vx-cut forget {}",
            cut.id,
            cut.id
        );
    }
    room_for(client, cut.points.len(), "a fork").await?;
    let at = Instant::now();
    let network = client.networks().create().name(name).await?;
    // All of them to their end: one still starting when the others are removed would be left behind.
    let started =
        join_all(cut.points.iter().map(|of| fork_one(client, cut, of, name, &network.id))).await;
    let members = match started.into_iter().collect::<Result<Vec<_>>>() {
        Ok(members) => members,
        Err(error) => {
            end(client, name).await.ok();
            client.network(&network.id).remove().await.ok();
            return Err(error);
        }
    };
    let started_ms = ms(at);
    let env = Env {
        name: name.to_owned(),
        via: cut.via,
        vnet: cut.vnet.clone(),
        members,
    };
    let at = Instant::now();
    if let Err(error) = wire_all(client, &env, cut.how == How::Cut.word()).await {
        destroy(client, &env).await.ok();
        return Err(error);
    }
    Ok((env, started_ms, ms(at)))
}

/// Ends every machine of an environment and removes it, its disks and its network.
pub async fn destroy(client: &Client, env: &Env) -> Result<()> {
    try_join_all(env.members.iter().map(|member| async move {
        client.machine(&member.machine).stop().force().wait().await?;
        client
            .machine(&member.machine)
            .remove()
            .disks(RemoveDisks::All)
            .await?;
        Ok::<_, anyhow::Error>(())
    }))
    .await?;
    let mut networks: Vec<&NetworkId> = env.members.iter().map(|member| &member.network).collect();
    networks.sort_by_key(|network| network.to_string());
    networks.dedup();
    for network in networks {
        client.network(network).remove().await?;
    }
    Ok(())
}

/// Ends whatever there is of an environment, whatever phase its machines are in, and answers how
/// many machines that was. Unlike [`load_env`] it asks nothing of them: a member that stopped,
/// or never started, is removed with the rest.
pub async fn end(client: &Client, name: &str) -> Result<usize> {
    let machines = client.machines().list().await?;
    let members: Vec<Member> = machines
        .iter()
        .filter(|machine| machine.labels.get(L_ENV).map(String::as_str) == Some(name))
        .filter_map(|machine| member_of(machine).ok())
        .collect();
    let count = members.len();
    let left = Env { name: name.to_owned(), via: Via::Exec, vnet: String::new(), members };
    destroy(client, &left).await?;
    Ok(count)
}

/// Removes what a proof run of an environment left behind when it was stopped halfway: its forks,
/// which are named after the environment, and the cuts it took for itself.
pub async fn sweep(client: &Client, env: &str, purpose: &str) -> Result<usize> {
    let mut swept = 0;
    let prefix = format!("{env}-{purpose}-");
    for (name, _) in list_envs(client).await? {
        if name.starts_with(&prefix) {
            // What was left may be half started, and is ended whatever its phase.
            end(client, &name).await?;
            swept += 1;
        }
    }
    let mut cuts: Vec<String> = Vec::new();
    for point in client.points().list().await? {
        let labelled = |key: &str, value: &str| point.labels.get(key).map(String::as_str) == Some(value);
        if labelled(L_ENV, env) && labelled(L_FOR, purpose) {
            if let Some(id) = point.labels.get(L_CUT) {
                if !cuts.contains(id) {
                    cuts.push(id.clone());
                }
            }
        }
    }
    for id in cuts {
        forget(client, &load_cut(client, &id).await?).await?;
        swept += 1;
    }
    Ok(swept)
}

/// Removes the points of a cut.
pub async fn forget(client: &Client, cut: &Cut) -> Result<()> {
    try_join_all(cut.points.iter().map(|of| async move {
        client.point(&of.point).ready().await?;
        client.point(&of.point).remove().await?;
        Ok::<_, anyhow::Error>(())
    }))
    .await?;
    Ok(())
}
