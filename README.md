# cut

A consistent snapshot of a whole virtax environment, and forks of it that keep their connections.

virtax captures one machine in milliseconds and starts a copy of it in well under a second. A real
system is several machines that talk to each other, and there virtax leaves two gaps:

1. **A fork cannot keep its addresses.** virtax gives no address twice in a cluster, so a copy of a
   three-machine environment gets three new addresses. Every connection the machines had open to
   each other is dead on arrival, and so is every address one of them remembered.
2. **Points of several machines are not one moment.** Capture them one after the other and the
   second machine's point can hold a message the first machine's point has not sent yet. Start
   both and you have a system state that never existed.

`cut` closes both. `vx-cut capture` takes one point of every machine of an environment such that
the points together are a state the environment could really have been in: nothing in one of them
was received from another that has not sent it. `vx-cut fork` starts a whole new
environment from them, on its own network, beside the original, and the TCP connections that were
open between the machines at the capture carry on in the fork.

Fork a live three-member etcd cluster and the fork is an etcd cluster with every acknowledged
write, still answering the client connections the original had open, and nearly always with the same
leader in the same raft term. (Between its members etcd may connect anew: it gives up on a peer it
has not heard for 5 s, and on the slow test server a fork is held for longer.) The etcd image is the
stock one: no shell, no nftables, nothing of `cut` in it.

Built for the virtax holiday hackathon. Everything in this repository was written during it, but for
`guest.proto` and the text of the licence.

## What is new

- **A consistent cut across machines.** virtax has points of one machine. `cut` makes a set of
  them that fits together, and refuses it when a member was not held to the end.
- **Forks that keep their connections.** Addresses that are the same in every fork, on top of a
  cluster that never gives an address twice, without connection tracking.
- **A guest service.** `cut` reaches into machines through virtax's own extension point: a guest
  service that virtax puts in every member, which brings its own `nft` and `ip` and keeps the hold
  and the address maps. The `after-start-from-point` hook tells it that it is in a fork: it ends the
  lease the original gave the hold, and notes whether the fork woke held.
- **A way to prove it.** A workload whose books only add up if the cut was consistent, a runner
  that captures, forks and audits again and again, and the same runner for any check of your own.
- **Bisect over time.** `vx-cut keep` takes a cut now and then; `vx-cut bisect` forks a few of them
  to find the first in which your check fails, and gives you that state, running, to look at.

## What it measures

`vx-cut ledger` brings up an environment made to catch a bad cut: every node holds a balance, keeps
a TCP connection open to every other node, and sends transfers over it all the time. Money only
moves, so once the transfers in flight have landed, the balances must add up to what they started
with and each sender's total must equal its receiver's. `vx-cut ledger prove` captures the running
ledger, forks it, lets the fork run, audits its books, and repeats. A fork passes only if money moved
over every connection before the capture and again in the fork: still books always add up.

Three nodes, six connections, several hundred transfers a second, virtax 0.1.16, through the guest
service. Each row is a set of capture-fork-audit rounds; the files are in [evidence](evidence).

| Nodes | How the points were taken | Forks with sound books | Worst error |
|---|---|---|---|
| 3 | `cut` | 30 of 30 | 0 |
| 3 | `cut`, 200 ms between one machine's capture and the next | 10 of 10 | 0 |
| 8 | `cut` (56 connections) | 5 of 5 | 0 |
| 3 | one after the other, each point waited for (what a script does) | 0 of 15 | 7,802,316 missing |
| 8 | one after the other, each point waited for | 0 of 3 | 20,247,248 missing |
| 3 | pause every machine, capture, resume | 10 of 10 | 0 |
| 3 | one after the other, not waited for (26 ms for all three) | 8 of 10 | 3,658,152 missing |

An earlier version did not pass this. The one of 26 December failed all five rounds with eight nodes:
the first hold broke a connection in the original that was half open just then, and the books were
wrong from there on, in the original as well as in its forks. What was wrong, and what is done now, is
under [How it works](#how-it-works); those rounds are in
[evidence/earlier/26-december](evidence/earlier/26-december).

In every fork with sound books, every connection was one opened before the capture: no node
reconnected, and no node saw a reset. The live ledger was audited after every set and its books were
sound each time.

Pausing works too, and is the honest rival: it needs nothing in the machines. It gives points that
fit together, but not forks that keep their connections; those are `cut`'s address layer, which
these forks have as well.

The last row is luck, and luck runs out. The capture call answers before the machine has been stopped
and its memory taken, so three calls sent back to back stop all three machines at nearly the same
instant. Nothing promises it: other sets gave 10 of 10 and 7 of 10, and with 100 ms or 300 ms between
the calls it was 0 of 4 both times ([evidence/earlier](evidence/earlier)). `cut` does not depend on
timing, because of how its points are taken.

### A real system: etcd

[examples/etcd](examples/etcd) is a three-member etcd 3.6 cluster and a writer that sends counters
to each member over a connection it keeps open and remembers the last write each one acknowledged.
The check script asks the fork's own cluster for every key.

| How the points were taken | Sound | Lost acknowledged writes | Fork did not answer |
|---|---|---|---|
| `cut` | 36 of 36 | none | none |
| one after the other, each point waited for | 37 of 78 | 34 forks, 1 to 73 writes each | 7 forks |

Sound means: no acknowledged write is missing, the cluster holds no write that was never sent, all
three members answer and agree on one leader. In all 36 `cut` forks the writer still had the three
connections it had before the capture, and 34 were still in the original's raft term.

A torn etcd is harder to see than a torn ledger: etcd repairs much of it, which is why 37 plain
forks passed, and how many do varies a lot from one set to the next, from 9 of 10 to 0 of 12. In
three of the 7 forks that did not answer, the state of the machines was looked at: one of them had
stopped each time ([evidence](evidence/etcd-naive-4-silent.log)). Why was not caught. It happened to no
fork made by `cut`.

What the table does not show: in 10 of the 36 `cut` forks, one or two of the requests that were on
their way at the capture were still waiting for an answer after 15 s. A fork's members are held for
about 10 s on the test server, etcd closes a connection to a peer that has said nothing for 5 s, and
what was on its way over that connection is not sent again. A client has to be ready to send such a
request again, as with any etcd. How long a fork is held is the test server's doing: see the next
section.

### Finding when it went wrong

`vx-cut ledger fault` gives a node a bug: it adds one more than it was sent. With nine cuts taken
eight seconds apart and the bug put in at 10:58:19:

```
9 cuts of ledger, from 10:57:37 to 10:58:41 UTC
  cut   1 of 9 212784d5fd 10:57:37    5606 transfers  off by        0  torn 0  errors 0  GOOD
  cut   9 of 9 300e637ef0 10:58:41   72361 transfers  off by    10503  torn 0  errors 0  BAD
  cut   5 of 9 289ae87868 10:58:09   38027 transfers  off by        0  torn 0  errors 0  GOOD
  cut   7 of 9 2c54885439 10:58:25   54181 transfers  off by     4198  torn 0  errors 0  BAD
  cut   6 of 9 2a77cae10f 10:58:17   46486 transfers  off by        0  torn 0  errors 0  GOOD
it went wrong between 10:58:17 and 10:58:25 UTC, found with 5 forks
```

Tried three times, with the bug put in early, halfway and late, the answer was each time the eight
seconds that had it, with five forks ([evidence](evidence)/bisect-*.log).

This only works on cuts that are sound: on torn ones every fork is bad, bug or no bug.

### When things go wrong

[tests/cluster.sh](tests/cluster.sh) breaks things on purpose on a real cluster: the caller killed
between two captures, captures that outlast the hold or nearly do, two cuts of one environment at
once, someone else letting go halfway through one, a member that tries another's real address while
held, a fork given the original's name, and points taken without a hold but labelled as a cut's. Each
is refused, and the original's books are sound afterwards. It also opens connections all through the
moment a hold begins, some of them half open just then, and closes others during it with their last
words still to send. None of it may be lost, in the original or in the fork. All 28 checks pass, with
the guest service and without it ([evidence](evidence)/cluster-*.log).

## What a cut costs the environment

To the programs in it, a hold is a network that says nothing for a while. Their clocks keep
running: a paused virtax machine's clock does not stand still (measured: 5.0 s paused, 5.1 s of
uptime gone), so pausing instead of holding hides nothing. A machine started from a point does
carry on from the point's clock, so the time a cut spends as points costs nothing.

On the test server, medians over the 30 ledger rounds:

| | |
|---|---|
| Holding three members | 78 ms |
| Capturing them, each point waited for | 0.9 s |
| Letting them go | 1.1 s |
| Until every connection of the original has carried something again | 0.9 s |
| Fork: machines started, guest service told | 6.5 s |
| Fork: new address maps on every member, then let go | 0.7 s |
| Until every connection of the fork has carried something again | 1.1 s |

So the original is silent for 2 to 3 s, and a fork for 7 to 9 s after it is asked for. Any timeout in
the environment that is shorter fires, as it would on a network that went quiet for as long. etcd
closes a peer connection after 5 s without a word and elects a leader after 1 s by default, which
is why the example raises its election timeout and why some requests in its forks waited.

The first cut of an environment takes longer, since all of its memory is new to virtax: 3 to 4 s for
the first of nine and about 2 s for those after it, and once 18 s for a first one on an earlier day.
An original whose timeouts are shorter than that will notice the first.

More members take longer, on two processors above all. With eight, the original was held for 7 to 12 s
(24 s the first time), and a fork was let go 25 to 30 s after it was asked for.

These numbers are from a small rented VM in which virtax runs inside another VM: three levels of
virtualisation, two processors shared by up to sixteen machines. How much of a fork's 7 s is the
server and how much is `cut` was measured, three machines at once with the ledger running beside
them ([evidence/fork-time](evidence/fork-time)):

| | |
|---|---|
| A fork by `vx` alone, until its first answer to `true` | 2.6 to 3.9 s |
| The same with nothing else running | 1.9 to 2.6 s |
| One machine alone | 0.8 to 0.9 s |
| A fork by `cut` (two slower than most), until virtax first calls the guest service | 2.9 to 4.5 s |
| The same, until all three were let go | 7.2 to 7.4 s |

So about half of it passes before `cut` is first called. The other half is `cut`'s: asking whether the
member woke held, setting the new maps, and waiting for the slowest member before any may talk. None
of it has been measured on real hardware. Correctness does not depend on any of it.

## How it works

**Virtual addresses.** Every member of an environment has a virtual address, on its loopback
device, that is the same in every fork. Programs use those. On the way out of a member, an
nftables rule rewrites the virtual destination to the real address virtax gave that peer, and the
source to the member's own real address; on the way in, another rewrites them back. The rewrite
keeps no state: it is two maps. A connection is between two virtual addresses, so when a fork gets
new real addresses, only the maps change, and the connection never notices.

**Hold, capture, let go.** Before the captures, every member is told to keep its own packets to
the other members in. From then on no member can cause a change in another. What it
had sent before, the other may or may not have received: TCP sends it again. So the points can be
taken in any order, over any length of time, and no point holds a message another has not sent.
(This is the consistent cut of Chandy and Lamport, made by silence rather than by markers: no
message crosses it, so there are none to record.) Then every member is let go. The machines keep
running throughout; only what they say to each other waits.

**A hold is a quiet network, not a broken one.** The obvious way to keep a packet in is to drop it
where it leaves. This project did, until the run with eight machines lost a connection in the original:
the kernel tells the sender of a packet dropped there, and takes a connection whose handshake it
could not answer for as lost. Any that was half open when the hold began was gone a second later. So a
held packet is sent instead, to an address of the member's own loopback net where a rule drops it on
arrival. The sender sees what a silent network looks like, and TCP and UDP both know how to live with
that. For the same reason a member has a second route to the others that leads nowhere and is used only
when there is no other: a machine started from a point is without its routes for a moment, and whoever
sends just then would be told so. `tests/cluster.sh` has these cases.

**What a hold covers.** The virtual addresses, and the other members' real ones, for a program that
found out one of those. It does not cover IPv6, multicast, packets a member forwards for others, or a
service outside the environment that two members both write to and read from: a message that goes
round that way can tear a cut, and nothing would tell. Such a service belongs in the environment.

**A hold has an end.** A member told to hold is given a lease (60 s unless said). If nobody lets
it go, because the caller died, it lets itself go. That alone would be a trap: a capture that
outlasts the lease would be taken of members that talk. So letting go answers whether the member
was still held, and a cut in which any member was not is refused and its points removed. Try it:
`vx-cut capture ENV --gap-ms 4000 --lease-ms 2500`. The lease is in the point too, and runs on in a
fork until the fork is told what it is, so a cut that ends with less than 10 s of it left is refused
as well. Only a fork's hold has no lease: should `vx-cut` die before the fork is handed over, it stays
silent, since some of its members may still have the original's addresses.

**A hold has an owner.** It carries the id of the cut it is for. Another cut of the same environment
is refused while it lasts, since two that shared a hold would each let go of members the other still
counts on.

**A cut is finished or it is nothing.** Its points get a last label only once every member was found
held to the end. A caller that dies halfway leaves points without it, and those are not forked. Nor
are points taken without a hold (`--mode naive`), unless `vx-cut fork` is told `--anyway`.

**Back soon after a hold.** TCP sends again what a hold dropped, but waits twice as long before every
try, so after a long hold the next one can be many seconds off. Members have that wait capped at a
second (`tcp_rto_max_ms`), and the number of tries raised to match. After holds of 10 to 12 s,
every connection of the original was talking again within 1.2 s, and every one of the fork within
1.4 s, in 12 of 12 rounds. The same program without the cap took 2 to 12 s in the original and 7 to
12 s in the fork, in all of 8 rounds (`evidence/long-hold-*.json`).
Two kinds of connection have a number of tries of their own, raised too. With the kernel's own and the
cap, one that was being opened was given up 7 s into a hold, and one its program had closed with bytes
still to send lost those bytes after 2 s.
This is for all of a member's TCP: it gives up on a dead peer after some four minutes, not fifteen,
and on one that never answered after two.
A guest kernel older than 6.15 does not have the cap; it is left as it is.

**Forks wake held.** The hold is nftables state in the member's kernel, so it is in the points. A
fork's members wake unable to say anything to each other, and `vx-cut fork` checks that they did,
and that it was this cut that held them: if not, the point was taken after the hold ended, and the
fork is ended rather than handed over. Then each member is given the new maps, and all are let go only
when every one has its own. Letting them go one by one is a bug this project had for an hour: a
member that talks early reaches a peer that does not know its new address yet, and that peer's
kernel answers the stranger with a reset.

**The guest service.** `guestd` is a small gRPC server that virtax's init starts in every member
(`[[cluster.guest_services]]`). It answers `Wire`, `Hold`, `Release` and `Status`, which `vx-cut`
calls through `machine.call`, and virtax's `Hook`: when a machine starts from a point it notes
whether it woke held, holds it if not, and ends whatever lease the original had. Its image carries
`nft`, `ip` and their libraries, and the service runs them from its own files, so the member's image
needs nothing.
Without the service (`--via exec`) `vx-cut` runs `nft` in the machine, which its image must then
have.

**No state of its own.** What belongs to an environment or a cut is found by labels on the
machines and points (`cut-env`, `cut-id`, `cut-member`, `cut-vip`, `cut-via`). There is no
database and no file to lose; `vx machine list` shows everything `cut` knows. A fork is an
environment like any other, so a cut of a fork can be forked again (tested).

## Run it

You need a virtax 0.1.16 cluster (one-server mode is enough), Rust 1.100 or later, and
`VIRTAX_API` and `VIRTAX_API_KEY` set as for `vx`.

```sh
cargo install --path .                          # puts vx-cut in ~/.cargo/bin
vx-cut ledger up --name ledger --nodes 3        # three nodes, transfers running
vx-cut ledger audit ledger --resume             # the live books are sound
vx-cut capture ledger                           # prints the cut's id
vx-cut fork <cut-id> --name ledger-copy         # a second ledger, same connections, new network
vx-cut ledger audit ledger-copy                 # its books are sound too
vx-cut ledger prove ledger --rounds 10                 # capture, fork, audit, ten times
vx-cut ledger prove ledger --rounds 10 --mode naive    # the same without cut
vx-cut keep ledger --every-s 8 --take 9 &              # a cut every 8 seconds
vx-cut ledger fault ledger n2                          # meanwhile: a bug
vx-cut ledger bisect ledger                            # when did it go wrong?
vx-cut ls
vx-cut destroy ledger-copy
```

Your own environment is a file ([examples/etcd/etcd.toml](examples/etcd/etcd.toml)): members,
their images and commands, with `{vip}` and `{vip:NAME}` where an address goes.

```sh
vx-cut up examples/etcd/etcd.toml
vx-cut prove etcd --rounds 5 -- examples/etcd/check.sh   # any command: 0 means the fork is sound
vx-cut bisect etcd -- examples/etcd/check.sh             # the first cut whose fork fails it
vx-cut members etcd                                      # name, machine, virtual and real address
```

### The guest service

Without it `vx-cut` falls back to `--via exec`. To add it to a cluster:

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl -p cut-guest
cp target/x86_64-unknown-linux-musl/release/cut-guest guestd/
podman build -t REGISTRY/cut-guest:1 guestd && podman push REGISTRY/cut-guest:1
```

```toml
# cluster.toml
[[cluster.guest_services]]
name = "cut"
image = "REGISTRY/cut-guest:1"
command = ["/bin/cut-guest"]
hooks = ["after-start-from-point"]
```

Then `virtax-install up cluster.toml`. A worker fetches images only from public addresses, or
from a registry the cluster has a credential for (`vx registry-credential create`), and never
from loopback; a registry on the server's own address works once it has a credential.

## Things learned about virtax 0.1.16

Each of these cost time, and may save someone else's.

- `capture` answers before the machine is stopped and its memory taken. Until the point is ready,
  the machine can refuse an exec ("phase: paused") and the point's disk cannot be copied.
- A paused machine's clock keeps running; a machine started from a point carries on from the
  point's clock, with the wall clock set right.
- Replacing an image's command keeps the image's arguments. `vx-cut up` treats a command as the
  whole command.
- An image's working directory is not made when the image does not have it. The etcd image names
  one it lacks, and the machine ends with "cannot run the command: No such file or directory".
- When the storage pool is full, machines wait rather than fail, and so does everything that
  talks to them. A guest that rewrites a file on disk many times a second fills it through the
  layers captures leave. `vx-cut` checks the pool's room before a cut or a fork, and every
  command it runs in a machine has a time limit.

## What it does not do yet

- A member has one net and only its boot disk is forked.
- IPv4 only, and members must use the virtual addresses to talk to each other.
- Packets are dropped, not kept, while an environment is held. TCP sends them again within about a
  second of the hold's end. For UDP they are gone, as on any network that loses some.
- A hold does not cover IPv6, multicast or services outside the environment (see above).
- Connections to the world outside the environment are not held, and are dead in a fork.

## Layout

- `src/env.rs`: environments, cuts, capture, fork.
- `src/spec.rs`: an environment's file.
- `src/ledger.rs`: the ledger environment and its audit.
- `src/vx.rs`: commands, files and guest service calls in a machine, over the virtax Rust SDK.
- `guestd/`: the guest service and its image. `proto/`: what it speaks.
- `guest/cutnet.sh`, `guest/tcp.sh`: the address layer without the guest service.
  `guest/ledger.py`: a ledger node.
- `examples/etcd/`: the etcd environment, its writer and its check.
- `src/bisect.rs`: the search for the first bad cut.
- `evidence/`: the recorded rounds behind the tables above, and `summary.py`, which works the tables
  out from them. The ledger, the long holds and `cluster-*.log` are of commit `be3f0d2`; etcd and
  bisect were run on the one before it, which differs only in how strictly the ledger judges itself.
  `evidence/earlier/` has the rounds of earlier versions. In those of 26 December `cut` failed with
  eight nodes (see above), and one bisect of three stopped at its first cut, whose fork had broken
  connections; in the others `cut` passed every round. The numbers for the rest differ.

Tests: `cargo test --workspace` (the audit's judgement, the environment file, the search, what a fork
says of how it woke; 18 tests) and, on a cluster, `tests/cluster.sh`.

## Licence

Apache-2.0, see [LICENSE](LICENSE). `proto/proto/guest.proto` is taken from virtax, which is under the
same licence. etcd, Alpine, nftables and Python are used as published images and packages, each
under its own licence; none is in this repository.
