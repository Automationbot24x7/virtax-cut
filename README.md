# Cut

[Replay the race](https://automationbot24x7.github.io/virtax-cut/) · [See the hosted proof](https://github.com/Automationbot24x7/virtax-cut/actions/runs/52599219106)

**Fork a cluster with packets still in flight. Change which one arrives first.**

Two clients send a single UDP request each to stock Memcached. Both try to claim the
same key. Both clients exit. Neither request has reached the cache. A third request
has already incremented a counter, but its network receipt was lost.

Cut takes a group of virtax points. **Destroy all three machines.** Start two forks from
those same points, delay a different sender in each, and read the cache over loopback.

| Restored network | First value of `seat` | After both requests | `visits` |
| --- | --- | --- | ---: |
| [Delay blue](evidence/lab/race/channel/red.json) | red | red | 1 |
| [Delay red](evidence/lab/race/channel/blue.json) | blue | blue | 1 |
| [Control without packet journals](evidence/lab/race/service/neither.json) | absent | both requests lost | 1 |

[Session](evidence/lab/session.log) · [The cut](evidence/lab/race/channel/cut.json) ·
[Raw virtax labels](evidence/lab/race/channel/labels.json) ·
[Run the proof](.github/workflows/proof.yml)

These are observations from a real run on virtax 0.1.26. The control has the same
applications and drops both adds at the cache's network interface. Fresh clients later
reach it. The two forks above require **no application retries**. The missing datagrams
are inside the senders' points. The one already processed is suppressed at the receiver.

## Check it

With a checkout and Python 3.10 or newer, no cluster or dependencies required:

```sh
python3 evidence/summary.py
python3 tools/check_race.py --require-lifecycle evidence/lab/observed/race
python3 tools/check_seal.py evidence/lab/race/channel/cut.json --labels evidence/lab/race/channel/labels.json
```

The checker decodes the guest records independently, reconstructs the ordered group
digest, and checks both ends of each channel. It reads Memcached's raw replies.
One setup write plus two attempts to add the key give `cmd_set 3`. The winning value
must stay unchanged as the second request arrives. A duplicate increment would change
`visits` or `incr_hits`. A duplicate in the tunnel is required.

To run live, use **Actions → Fork a UDP race and a live ledger → Run workflow** on a
public fork, or use a **fresh disposable** x86-64 Ubuntu 26.04 machine with KVM,
kernel 6.17 or later, a private IPv4 subnet, internet egress and passwordless sudo.

```sh
git clone https://github.com/Automationbot24x7/virtax-cut
cd virtax-cut
scripts/one-host.sh --disposable /tmp/cut-results
```

[The installer](scripts/one-host.sh) checks KVM by creating a VM. It installs DKMS,
services, Rust and a local registry, creates a sparse test volume and adjusts networking
and SSH. Use an isolated machine and discard it afterwards. Do not expose the test
cache to the Internet. No cloud or repository credentials are needed.

On an empty cluster with the matching guest service already installed:

```sh
scripts/prove.sh /tmp/cut-results
scripts/suite.sh /tmp/cut-long
```

Give each command a new directory. The short proof also partitions a dual-stack
UDP stream and forks an active TCP ledger. Every held ledger must balance. Each
sequential control must break conservation, with per-link differences explaining
the exact total. A timeout alone cannot pass that check. The longer suite exercises
stock etcd, larger ledgers, failures, cleanup and regression search.

## How a channel becomes part of a point

Virtax captures one machine at a time. A receiver's point can otherwise remember
a payment the sender's point never made. Simply blocking traffic during capture
restores causal order but discards packets already on the wire.

1. **Route.** Each guest runs a [service](guestd/src/relay/) with a TUN device.
   Applications use stable IPv4 or IPv6 addresses. Only the service's marked UDP
   socket can send to a peer over the real network. Each direction is numbered
   independently. Keep the complete inner IP packet until the peer confirms
   injection into its own TUN device.
2. **Hold.** Close relay transmission and injection under the same lock as the packet
   transitions. Local programs keep running. Each guest reports its incoming prefixes.
   After all holds, [the controller](src/channels.rs) sends those receipts back to
   the corresponding senders. They hash the retained bytes again and freeze a record.
3. **Capture.** Take the points in parallel. After that record is frozen, newly
   admitted local sends wait in a separate queue in guest memory. Its own digest
   is checked at restore and release. This tail is local to each image and lies
   outside the earlier group seal.
4. **Release and seal.** On the tested build, a healthy frozen boot disk can witness
   that a snapshot was taken before storage completes. On other builds, or with
   `CUT_FULL_WAIT=1`, wait for the point. Check each release and the remaining lease.
   Wait for every point to be ready and free of doubt before writing completion labels.
   The seal binds the method, group, virtual addresses, point IDs and guest records.
5. **Restore.** Create machines from the points and boot disk copies on a fresh virtax
   network. The guest checks its restore generation and hold owner. It rebuilds the
   record from memory. Compare every record against the seal before opening the group.
   Replace the real address maps and give the fork a new network epoch. Retry missing
   packets, ignore duplicates and reject envelopes from another epoch.

For each directed link the [Rust checks](proto/src/channel.rs) require

```text
trimmed  <=  injected at peer  <=  transmitted  <=  issued
   T                R                   X             S
```

The sender has removed only the prefix through T. Both endpoints must agree on
the digest through R. Packets (T, R] are already at the receiver but may be retried.
Packets (R, S] must still be present at the sender. A gap or changed byte invalidates
the record. Packets still inside the guest kernel travel with the machine's memory.

The [race](scripts/race.py) puts red at (0, 1, 2, 2) and blue at (0, 0, 1, 1)
before capture. The [stream experiment](scripts/parcels.py) also sends during the
hold and after the fence. It predicts one deliberate omission **after** TUN injection
in a third fork to demonstrate exactly where the guarantee ends.

## Results

All recorded release rounds on **virtax 0.1.26**. Four fresh GitHub runners and
one slower nested lab machine. One worker per cluster. The
[evidence guide](evidence/README.md) links every run, including the cold starts.

| Experiment | Observed result |
| --- | --- |
| One-shot Memcached race | 6 point groups produced both predicted winners. All 6 dropping controls lost both claims. |
| IPv4 and IPv6 stream | Original and both unfiltered forks received all 32 packets in order on each runner. Each filtered fork missed exactly its predicted packet. |
| TCP ledger, held | **28 of 28 balanced**, including both [eight-machine trials](evidence/lab/suite/ledger-8-cut-0.json). |
| TCP ledger, sequential | **0 of 10 balanced**. Every error matches the differences in the individual books. |
| Burst and pause controls | Both balanced in 2 of 2 trials each. |
| Stock etcd | 3 of 3 held forks passed the counter check, 0 of 3 sequential forks did. Only 1 held fork passed the stricter check for an unchanged term and no new errors, reconnects or pending writes. |
| [Regression search](evidence/lab/suite/bisect.log) | Found the seeded fault at snapshot 5 of 8. |
| Cluster tests | 28 of 28 passed on each of [channel](evidence/lab/suite/cluster-channel.log), [service](evidence/lab/suite/cluster-service.log) and [exec](evidence/lab/suite/cluster-exec.log). |

The matched ledger experiment uses the same transport, three machines and 200 ms
between captures. With delivery held, all 8 copies balanced. With it open,
all 8 broke. This comparison is separate from the zero-gap timing series.

### How long is the interruption?

Three-member journal ledger, no artificial gap. Median and full range in milliseconds.
The source figure is the longest interval between observed application ACKs on any
link per round. The fork figure includes startup, remapping and a successful
progress probe on every link.

| Host | Rounds | Longest source ACK gap | Fork to confirmed traffic |
| --- | ---: | ---: | ---: |
| GitHub-hosted Ubuntu 26.04 | 12 | 337.9 (201.4–540.9) | 492.0 (445.0–726.0) |
| [Nested lab, two vCPUs](evidence/lab/suite/ledger-3-cut-0.json) | 4 | 1,592.8 (1,437.2–1,664.0) | 5,362 (5,139–5,484) |

Larger groups cost more. In the lab the two eight-member forks took 25,366 and
26,715 ms to confirm progress. The [profile](evidence/lab/suite/timing.log)
separates machine creation, wiring and release times for three machines.

The [relay unit test](guestd/src/relay/tests.rs) also enumerates 11,250 bounded
delivery schedules in memory. It varies both hold times, deliveries and ACK loss,
then compares every injected byte with the original stream after loss ends.
This is a finite test of the Rust state transitions, separate from the live VM trials.

**A failure we kept.** The 26 December implementation passed **0 of 5** eight-member
rounds. [Raw failures](evidence/archive/sdk-0.1.16/earlier/26-december/ledger-8-cut-0.json).
An output drop could return an error to the local sender during a handshake.
The old results are separate. We do not use old etcd losses as evidence against
sequential capture because [virtax #1987](https://github.com/boxd-sh/virtax/issues/1987)
could separate memory from disk before 0.1.20.

## Install

Use a disposable x86-64 Ubuntu 26.04 test host with KVM, passwordless sudo and a private
IPv4 address. See the [one-server instructions](https://docs.virtax.dev/setup/install/one-server).
Pin `[release]` to `version = "0.1.26"` in `cluster.toml`. Check `vx version`,
`vx cluster version` and `vx cluster pool`. Use the operator environment from the installer.
Keep the state directory **outside** this repository. A pool close to its reserve can stall
a machine. Leave room for all the originals, points and copies.

For an existing disposable cluster, install Rust 1.100.1, musl-tools, a C toolchain, jq,
Python 3 and podman. The examples use `VIRTAX_API` and `VIRTAX_API_KEY` exactly as `vx` does.
Build from this checkout.

```sh
rustup target add x86_64-unknown-linux-musl
export CARGO_BUILD_TARGET=x86_64-unknown-linux-musl CARGO_PROFILE_DEV_DEBUG=0
cargo test --workspace --locked
cargo build --workspace --locked
export PATH="$PWD/target/$CARGO_BUILD_TARGET/debug:$PATH"
```

For a ledger without the service, use `--via exec` in the next section. The shell route
requires `ip` and `nft` in each guest. The example Alpine workload can install nftables
at startup. The stock etcd image requires the guest service.

To add the service, choose an image name in a registry reachable by the worker. Set
`IMAGE` in your shell. With a private registry, configure `vx registry-credential create`
first. Stop the test machines before changing the guest service.

```sh
cp target/$CARGO_BUILD_TARGET/debug/cut-guest guestd/
strip guestd/cut-guest
podman build -t "$IMAGE" guestd
podman push "$IMAGE"
```

Append the following stanza to the cluster file. Replace the example image with the
exact name you pushed, then run `virtax-install up cluster.toml` from the installer
directory and check `vx guest-service list`.

```toml
[[cluster.guest_services]]
name = "cut"
image = "registry.example.org/cut-guest:1"
command = ["/bin/cut-guest"]
hooks = ["after-start-from-point"]
```

## Use it

```sh
vx-cut ledger up --name book --nodes 3 --via channel
vx-cut capture book | tee /tmp/book.capture
id=$(awk '$1=="cut" {print $2}' /tmp/book.capture)
vx-cut fork "$id" --name copy
vx-cut members book
vx-cut members copy
vx-cut ledger audit copy
vx-cut destroy copy
vx-cut forget "$id"
vx-cut destroy book
```

For your own system, start with [the etcd specification](examples/etcd/etcd.toml).
`{vip}` is this machine's address and `{vip:NAME}` is a peer's. Wait for the cluster to
elect a leader and the writer to start before the first capture.

```sh
vx-cut up examples/etcd/etcd.toml --via channel
vx-cut prove etcd --rounds 3 --run-ms 3000 --out etcd.json -- examples/etcd/check.sh
vx-cut destroy etcd
```

The checker gets the fork's name as its last argument. Exit zero for success and print a
JSON verdict on the last line. `prove` is an experiment runner. Inspect its JSON for failures
even on a successful process exit. `scripts/prove.sh` makes the ledger comparison a pass/fail test.


### Find a regression

`keep` retains a history. `bisect` tests the endpoints and forks intermediate cuts, then
prints commands to reopen the last good and first bad states. Use a deterministic check with
a single transition from good to bad.

```sh
vx-cut ledger up --name search --nodes 3
vx-cut keep search --every-s 4 --take 4
vx-cut ledger fault search n2
sleep 2
vx-cut keep search --every-s 4 --take 4
vx-cut ledger bisect search
vx-cut ls
```

Remove the example with `vx-cut destroy search` and `vx-cut forget ID` for each retained
cut. Destroying an environment leaves its history available.

## What the checks establish

* A healthy channel retries admitted packets and injects each sequence into the
  peer TUN at most once, in order, assuming eventual network progress. Applications
  can still time out. IP filtering, a full receive buffer or a closed UDP socket
  can still lose data after injection. The experiment checks application payloads too.
* One virtax network and a boot disk per member. Use only internal unicast over the
  virtual addresses. No forwarding, shared external services or guarantees about
  a common wall clock. The outer transport is IPv4. Inner MTU is 1280 bytes.
  Journal mode supports up to 32 members and 16,384 retained packets per member.
  It applies backpressure at that limit. TUN drops and relay faults invalidate a cut.
* The guest service provides a channel by default when installed. Explicit
  `--via service` and `--via exec` are IPv4-only modes that discard packets during
  holds and rely on TCP retransmission. Use them for the controls. The shell
  version needs nftables and ip in each guest. TCP timeout tuning affects the guest.
* Use trusted applications and a dedicated cluster. A digest checks agreement,
  not authenticity. Do not run overlapping administration. An interrupted capture
  normally expires. After checking ownership, `vx-cut let-go NAME` can release
  an abandoned source. A partly wired branch deliberately stays closed. Inspect
  `vx-cut ls`, then explicitly destroy leftover environments and forget unused cuts.
* A ledger audit requires fresh stop receipts, complete directed books, a balanced
  account on every machine, settlement and no replaced connection. The experiment
  runner also checks progress on every link. Broken balances include activity after
  restore. They do not quantify the gap between points at capture.
* The stock etcd example raises the election timeout. The check compares the latest
  value of each writer's key with its acknowledged and in-progress counters, plus
  membership, leadership and term. It does not prove every write survived or every
  session stayed open. A failed read is not a count of lost writes. The parent is
  sampled later, which can hide reconnects. See [the checker](examples/etcd/check.sh).

## What was built and where it fits

The CLI, guest service, workload, checkers, proof scripts and experiments were built during
the virtax holiday hackathon. Claude and OpenAI Codex assisted with implementation and review.
Virtax supplies the single-machine point, disk copies, network allocation, guest lifecycle
and RPC path. Cut builds the protocol between those primitives.

[Chandy and Lamport](https://lamport.azurewebsites.net/pubs/chandy.pdf) formalized consistent
distributed snapshots. [VNsnap](https://www.cerias.purdue.edu/assets/pdf/bibtex_archive/2008-25-report.pdf)
applied distributed snapshots to virtual networks. [Staghorn](https://www.sandia.gov/research/publications/details/staghorn-an-automated-large-scale-distributed-system-analysis-platform-2016-09-01/)
also captured emulated networks. Other virtax projects exploring this space include
[Midsentence](https://github.com/Patricio1981/virtax-hackathon),
[Parallax](https://github.com/johaankjis/parallax-virtax),
[Multiverse](https://github.com/rhedwan/multiverse),
[Blackout](https://github.com/swiftbotlabs/blackout) and
[Ramify](https://github.com/JahanzaibMohsin9/ramify). Ramify inspired the hosted-runner
comparison against a control and encouraged checking packet frontiers on each restore. No code was taken from those projects.

Cut is [Apache-2.0](LICENSE). [NOTICE](NOTICE) credits the adapted virtax guest protocol.
The Rust crates and the externally fetched images and packages retain their own licenses.
