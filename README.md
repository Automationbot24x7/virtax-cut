# cut

One consistent point of a whole virtax environment, and forks of it that keep their connections.

virtax captures one machine in milliseconds and starts a copy of it in well under a second. A real
system is several machines that talk to each other, and there virtax leaves two gaps:

1. **A fork cannot keep its addresses.** virtax gives no address twice in a cluster, so a copy of a
   three-machine environment gets three new addresses. Every connection the machines had open to
   each other is dead on arrival, and so is every address one of them remembered.
2. **Points of several machines are not one moment.** Capture them one after the other and the
   second machine's point can hold a message the first machine's point has not sent yet. Start
   both and you have a system state that never existed.

`cut` closes both. `vx-cut capture` takes one point of every machine of an environment such that
the points together are a state the environment really was in. `vx-cut fork` starts a whole new
environment from them, on its own network, beside the original, and the TCP connections that were
open between the machines at the capture carry on in the fork.

Fork a live three-member etcd cluster and the fork is an etcd cluster with the same leader, in the
same raft term, with every acknowledged write, still answering the client connections the original
had open. The etcd image is the stock one: no shell, no nftables, nothing of `cut` in it.

Built for the virtax holiday hackathon. Everything in this repository was written during it.

## What is new

- **A consistent cut across machines.** virtax has points of one machine. `cut` makes a set of
  them that is one moment, and can tell when it failed to.
- **Forks that keep their connections.** Addresses that are the same in every fork, on top of a
  cluster that never gives an address twice, without connection tracking.
- **A guest service.** `cut` reaches into machines through virtax's own extension point: a guest
  service that virtax puts in every member, which brings its own `nft` and `ip` and keeps the hold
  and the address maps. It uses the `after-start-from-point` hook so that a fork cannot say a
  word with the addresses of the environment it was copied from.
- **A way to prove it.** A workload whose books only add up if the cut was consistent, a runner
  that captures, forks and audits again and again, and the same runner for any check of your own.

## What it measures

`vx-cut ledger` brings up an environment made to catch a bad cut: every node holds a balance, keeps
a TCP connection open to every other node, and sends transfers over it all the time. Money only
moves, so once the transfers in flight have landed, the balances must add up to what they started
with and each sender's total must equal its receiver's. `vx-cut ledger prove` captures the running
ledger, forks it, lets the fork run, audits its books, and repeats.

Three nodes, six connections, several hundred transfers a second, virtax 0.1.16, through the guest
service. Each row is a set of capture-fork-audit rounds; the files are in [evidence](evidence).

| How the points were taken | Forks with sound books | Worst error |
|---|---|---|
| `cut` | 30 of 30 | 0 |
| `cut`, 200 ms between one machine's capture and the next | 10 of 10 | 0 |
| pause every machine, capture, resume | 10 of 10 | 0 |
| one after the other, each point waited for (what a script does) | 0 of 15 | 1,710,845 missing |
| one after the other, not waited for (28 ms for all three) | 15 of 15 | 0 |

In every fork with sound books, all six connections were the ones opened before the capture: no
node reconnected, and no node saw a reset. The live ledger the cuts were taken of was audited
after its rounds and its books were sound too.

Read the last two rows together. The capture call answers before the machine has been stopped and
its memory taken, so three calls sent back to back land within 28 ms and all three machines are
stopped at nearly the same instant. That is luck, and nothing promises it: wait for each point
before asking for the next, as any script that wants to use the point does, and every single fork
had made-up books. An earlier run with 100 ms and 300 ms between unwaited captures
([evidence/earlier](evidence/earlier)) was 0 of 4 both times. `cut` does not depend on timing: its
forks are consistent with any gap, because of how they are taken.

### A real system: etcd

[examples/etcd](examples/etcd) is a three-member etcd 3.6 cluster and a writer that sends counters
to each member over a connection it keeps open and remembers the last write each one acknowledged.
The check script asks the fork's own cluster for every key.

| How the points were taken | Sound | Acknowledged writes lost | Same raft term as the original |
|---|---|---|---|
| `cut` | 12 of 12 | 0 | 11 of 12 |
| one after the other, each point waited for | 0 of 6 | 1, 7, 15, 1 and 4; one fork did not answer at all | 4 of 6 |

Sound means: no acknowledged write is missing, the cluster holds no write that was never sent, all
three members answer and agree on one leader. In all 12 `cut` forks the writer still had the
three connections it had before the capture, and in the original it never lost one.

What the table does not show: only 3 of the 12 `cut` forks were seamless, meaning no request
was left waiting. In the others one to three of the requests that were on their way at the
capture got no answer within 15 s. The fork's etcd logs say why: its members were held for
about 7 s after waking, etcd closes a connection to a peer that has said nothing for 5 s, and
what was on its way over that connection is not sent again. How long a fork is held is the test
server's doing: see the next section.

## What a cut costs the environment

To the programs in it, a hold is a network that says nothing for a while. Their clocks keep
running: a paused virtax machine's clock does not stand still (measured: 5.0 s paused, 5.1 s of
uptime gone), so pausing instead of holding hides nothing. A machine started from a point does
carry on from the point's clock, so the time a cut spends as points costs nothing.

On the test server, medians over the 30 ledger rounds:

| | |
|---|---|
| Holding three members | 42 ms |
| Capturing them, each point waited for | 1.0 s |
| Letting them go | 0.8 s |
| Fork: machines started, guest service told | 4.6 s |
| Fork: new address maps on every member, then let go | 0.6 s |

So the original is silent for about 2 s, and a fork for about 5 s after it wakes. Any timeout in
the environment that is shorter fires, as it would on a network that went quiet for as long. etcd
closes a peer connection after 5 s without a word and elects a leader after 1 s by default, which
is why the example raises its election timeout and why some requests in its forks waited.

These numbers are from a small rented VM in which virtax runs inside another VM: three levels of
virtualisation, two processors shared by up to eight machines. Almost all of the time is machines
being slow to answer after a capture or a start; `cut`'s own work is the 42 ms and part of the
0.6 s. It has not been measured on real hardware, where virtax starts a machine from a point in
a fraction of a second. Correctness does not depend on any of it.

## How it works

**Virtual addresses.** Every member of an environment has a virtual address, on its loopback
device, that is the same in every fork. Programs use those. On the way out of a member, an
nftables rule rewrites the virtual destination to the real address virtax gave that peer, and the
source to the member's own real address; on the way in, another rewrites them back. The rewrite
keeps no state: it is two maps. A connection is between two virtual addresses, so when a fork gets
new real addresses, only the maps change, and the connection never notices.

**Hold, capture, let go.** Before the captures, every member is told to drop its own packets to
the other members on their way out. From then on no member can cause a change in another. What it
had sent before, the other may or may not have received: TCP sends it again. So the points can be
taken in any order, over any length of time, and no point holds a message another has not sent.
Then every member is let go. The machines keep running throughout; only what they say to each
other waits.

**A hold has an end.** A member told to hold is given a lease (60 s unless said). If nobody lets
it go, because the caller died, it lets itself go. That alone would be a trap: a capture that
outlasts the lease would be taken of members that talk. So letting go answers whether the member
was still held, and a cut in which any member was not is refused and its points removed. Try it:
`vx-cut capture ENV --gap-ms 4000 --lease-ms 2500`.

**Forks wake held.** The hold is nftables state in the member's kernel, so it is in the points. A
fork's members wake unable to say anything to each other, and `vx-cut fork` checks that they did:
a member of a cut that wakes free means the point was taken after the hold ended, and the fork is
ended rather than handed over. Then each member is given the new maps, and all are let go only
when every one has its own. Letting them go one by one is a bug this project had for an hour: a
member that talks early reaches a peer that does not know its new address yet, and that peer's
kernel answers the stranger with a reset.

**The guest service.** `guestd` is a small gRPC server that virtax's init starts in every member
(`[[cluster.guest_services]]`). It answers `Wire`, `Hold`, `Release` and `Status`, which `vx-cut`
calls through `machine.call`, and virtax's `Hook`: when a machine starts from a point it holds
again and ends whatever lease the original had. Its image carries `nft`, `ip` and their
libraries, and the service runs them from its own files, so the member's image needs nothing.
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
cargo build --release
vx-cut ledger up --name ledger --nodes 3        # three nodes, transfers running
vx-cut ledger audit ledger --resume             # the live books are sound
vx-cut capture ledger                           # prints the cut's id
vx-cut fork <cut-id> --name ledger-copy         # a second ledger, same connections, new network
vx-cut ledger audit ledger-copy                 # its books are sound too
vx-cut ledger prove ledger --rounds 10                 # capture, fork, audit, ten times
vx-cut ledger prove ledger --rounds 10 --mode naive    # the same without cut
vx-cut ls
vx-cut destroy ledger-copy
```

Your own environment is a file ([examples/etcd/etcd.toml](examples/etcd/etcd.toml)): members,
their images and commands, with `{vip}` and `{vip:NAME}` where an address goes.

```sh
vx-cut up examples/etcd/etcd.toml
vx-cut prove etcd --rounds 5 -- examples/etcd/check.sh   # any command: 0 means the fork is sound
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
- UDP between members is dropped while an environment is held, as the network may always do.
- Held packets are dropped, not kept, so a connection that was sending waits for TCP to send
  again after the hold: up to about as long as the hold lasted.
- Connections to the world outside the environment are not held, and are dead in a fork.

## Layout

- `src/env.rs`: environments, cuts, capture, fork.
- `src/spec.rs`: an environment's file.
- `src/ledger.rs`: the ledger environment and its audit.
- `src/vx.rs`: commands, files and guest service calls in a machine, over the virtax Rust SDK.
- `guestd/`: the guest service and its image. `proto/`: what it speaks.
- `guest/cutnet.sh`: the address layer without the guest service. `guest/ledger.py`: a ledger node.
- `examples/etcd/`: the etcd environment, its writer and its check.
- `evidence/`: the recorded rounds behind the tables above.

Tests: `cargo test` (the audit's judgement and the environment file; 13 tests).
