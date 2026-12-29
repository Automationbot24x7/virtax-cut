//! Check both ends of every directed link. Carry the complete witness in
//! point labels, so another controller can open a fork without the writer,
//! a database or an external relay.
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as CODEC};
use cut_proto::{
    channel,
    member::{Book, FenceAnswer, FenceRequest, HoldAnswer, StatusAnswer, StatusRequest},
};
use futures::future::join_all;
use prost::Message;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use virtax::Client;

use crate::{
    env::{Cut, Env, How, Via},
    vx,
};

type Labels = BTreeMap<String, String>;
pub const SEAL: &str = "cut-seal";
const PREFIX: &str = "cut-journal-";
const MAX_CHUNKS: usize = 48;
const CHUNK: usize = 240;

fn plan(held: &[HoldAnswer], holder: &str) -> Result<Vec<FenceRequest>> {
    let epoch = &held.first().context("no members")?.epoch;
    channel::identity(epoch).map_err(anyhow::Error::msg)?;
    let members: BTreeSet<_> = held.iter().map(|m| &m.member).collect();
    ensure!(
        members.len() == held.len() && held.len() <= channel::MAX_MEMBERS,
        "invalid membership"
    );
    held.iter()
        .map(|sender| {
            ensure!(
                &sender.epoch == epoch && sender.receipts.len() + 1 == held.len(),
                "wrong network or size"
            );
            let receipts = held
                .iter()
                .filter(|dest| dest.member != sender.member)
                .map(|dest| {
                    let mut r = dest
                        .receipts
                        .iter()
                        .find(|r| r.peer == sender.member)
                        .with_context(|| {
                            format!("no receipt from {} for {}", dest.member, sender.member)
                        })?
                        .clone();
                    r.peer = dest.member.clone();
                    Ok::<_, anyhow::Error>(r)
                })
                .collect::<Result<_>>()?;
            Ok(FenceRequest {
                holder: holder.to_owned(),
                epoch: epoch.clone(),
                receipts,
            })
        })
        .collect()
}

pub async fn fence(client: &Client, env: &Env, held: &[HoldAnswer], id: &str) -> Result<Vec<Book>> {
    ensure!(
        held.iter()
            .map(|h| &h.member)
            .eq(env.members.iter().map(|m| &m.vip)),
        "held the wrong members"
    );
    let requests = plan(held, id)?;
    // Wait for every call to finish before rolling back on a failure.
    let results = join_all(
        env.members
            .iter()
            .zip(requests)
            .map(|(member, req)| async move {
                let answer: FenceAnswer =
                    vx::call(client, &member.machine, "Fence", &req, false).await?;
                let book = answer.book.context("guest returned no journal")?;
                ensure!(
                    book.member == member.vip && book.epoch == req.epoch,
                    "journal is from the wrong member"
                );
                Ok::<_, anyhow::Error>(book)
            }),
    )
    .await;
    let books = results.into_iter().collect::<Result<Vec<_>>>()?;
    channel::verify(&books, id).map_err(anyhow::Error::msg)?;
    Ok(books)
}

pub fn check_fork(cut: &Cut, restored: &[Book]) -> Result<()> {
    channel::verify(restored, &cut.id).map_err(anyhow::Error::msg)?;
    ensure!(
        restored == cut.books,
        "restored journals do not match the frozen cut"
    );
    Ok(())
}

pub fn pack(labels: &mut Labels, book: &Book) -> Result<()> {
    let data = CODEC.encode(book.encode_to_vec());
    ensure!(
        !data.is_empty() && data.len() <= MAX_CHUNKS * CHUNK,
        "journal does not fit on a point"
    );
    for (i, bytes) in data.as_bytes().chunks(CHUNK).enumerate() {
        labels.insert(
            format!("{PREFIX}{i:02}"),
            std::str::from_utf8(bytes)?.to_owned(),
        );
    }
    Ok(())
}

pub fn unpack(labels: &Labels) -> Result<Book> {
    let n = labels.keys().filter(|k| k.starts_with(PREFIX)).count();
    ensure!(
        (1..=MAX_CHUNKS).contains(&n),
        "missing or excessive journal labels"
    );
    let mut data = String::new();
    for i in 0..n {
        let chunk = labels
            .get(&format!("{PREFIX}{i:02}"))
            .context("missing journal chunk")?;
        ensure!(
            !chunk.is_empty() && chunk.len() <= CHUNK && (i + 1 == n || chunk.len() == CHUNK),
            "wrong length of journal chunk"
        );
        data.push_str(chunk);
    }
    let bytes = CODEC.decode(data)?;
    let book = Book::decode(bytes.as_slice())?;
    ensure!(book.encode_to_vec() == bytes, "noncanonical journal");
    Ok(book)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        write!(s, "{byte:02x}").unwrap();
    }
    s
}

/// Bind every point ID as well as its role to the same ordered list of
/// witnesses. This is an integrity check, not authentication of the operator.
pub fn fingerprint(cut: &Cut) -> Result<String> {
    ensure!(!cut.points.is_empty(), "empty cut");
    ensure!(
        cut.points.windows(2).all(|a| a[0].member < a[1].member),
        "unordered or repeated members"
    );
    ensure!(
        cut.points
            .iter()
            .map(|p| &p.vip)
            .collect::<BTreeSet<_>>()
            .len()
            == cut.points.len(),
        "repeated virtual address"
    );
    if cut.via == Via::Channel {
        ensure!(
            cut.how == How::Cut.word(),
            "a channel requires a held capture"
        );
        channel::verify(&cut.books, &cut.id).map_err(anyhow::Error::msg)?;
        ensure!(
            cut.books
                .iter()
                .map(|b| &b.member)
                .eq(cut.points.iter().map(|p| &p.vip)),
            "point and journal membership disagree"
        );
    } else if !cut.books.is_empty() {
        bail!("unexpected journals on another transport");
    }
    let mut parts = vec![
        b"cut-v1-group".to_vec(),
        cut.id.as_bytes().to_vec(),
        cut.env.as_bytes().to_vec(),
        cut.vnet.as_bytes().to_vec(),
        cut.at.to_be_bytes().to_vec(),
        cut.via.word().into(),
        cut.how.as_bytes().to_vec(),
    ];
    for (i, p) in cut.points.iter().enumerate() {
        parts.push(p.member.as_bytes().to_vec());
        parts.push(p.vip.as_bytes().to_vec());
        parts.push(p.point.to_string().into_bytes());
        parts.push(
            cut.books
                .get(i)
                .map(Message::encode_to_vec)
                .unwrap_or_default(),
        );
    }
    Ok(hex(&channel::digest(
        &parts.iter().map(Vec::as_slice).collect::<Vec<_>>(),
    )))
}

pub fn inspect(cut: &Cut) -> Result<Value> {
    ensure!(cut.done, "an unfinished cut has no seal");
    let points: Vec<_> = cut
        .points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let book = cut.books.get(i).map(|b| CODEC.encode(b.encode_to_vec()));
            json!({"member": p.member, "vip": p.vip, "point": p.point.to_string(), "journal": book})
        })
        .collect();
    let mut links = vec![];
    for b in &cut.books {
        for e in &b.edges {
            links.push(json!({"from": b.member, "to": e.peer,
                "trimmed": e.trimmed, "received": e.received_by_peer, "transmitted": e.transmitted,
                "issued": e.issued, "missing_at_receiver": e.issued-e.received_by_peer,
                "trimmed_digest":hex(&e.trimmed_digest), "receiver_digest": hex(&e.at_peer),
                "issued_digest":hex(&e.issued_digest)}));
        }
    }
    Ok(
        json!({"id":cut.id, "env":cut.env, "at":cut.at, "vnet":cut.vnet, "via":cut.via.word(),
        "how":cut.how, "seal":fingerprint(cut)?, "points":points, "links":links,
        "epoch":cut.books.first().map(|b| &b.epoch)}),
    )
}

pub async fn stats(client: &Client, env: &Env) -> Result<Value> {
    ensure!(env.via == Via::Channel, "stats requires --via channel");
    let results = join_all(env.members.iter().map(|m| async move {
        let s: StatusAnswer =
            vx::call(client, &m.machine, "Status", &StatusRequest {}, false).await?;
        let stats = s.relay.ok_or_else(|| anyhow!("{} has no relay", m.name))?;
        Ok::<_, anyhow::Error>(json!({"member":m.name,"vip":s.vip,"real":s.real,
            "ipv6": channel::ipv6(m.vip.parse()?).to_string(),"peers":s.peers,"held":s.held,
            "unwired":s.forked,"expired":s.leases_run_out,"relay":stats}))
    }))
    .await;
    Ok(Value::Array(
        results.into_iter().collect::<Result<Vec<_>>>()?,
    ))
}
