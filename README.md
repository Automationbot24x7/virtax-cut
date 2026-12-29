# Cut

**Fork a running cluster on virtax. Keep the TCP conversations between its machines.**
The original stays up. The copies get their own network. You can branch again from a branch.

A virtax point captures a single machine. If you take the sender's point before a transfer
and the receiver's after it, the fork can remember receiving money nobody sent. And even a
consistent set of points gets new addresses. Cut tackles the two problems separately.

1. A guest service holds outgoing peer traffic on every member. Cut waits for all of them,
   captures in parallel, checks every release and marks the points complete.
2. A fork wakes with those holds in memory. Cut checks the owner of each hold, changes
   the virtual-to-real address maps on **all** members and only then opens the network.

The ledger sends real transfers over open TCP streams. The sender subtracts before writing,
the receiver adds before acknowledging. The check stops new transfers, lets the remaining
ones settle and compares the totals on **each directed link** as well as the whole sum.
There is no reconnect loop after a connection has opened. The same CLI runs a check you supply,
or searches a history of cuts for the first bad state.

## See it run

On a public GitHub fork, open **Actions → Fork a live ledger → Run workflow**.
The [workflow](.github/workflows/proof.yml) installs a pinned test cluster and uploads
the comparison. The hosted runner still needs verification. The [clean install](evidence/clean/)
passed on a separate nested VM. To try the installation yourself on a **fresh disposable**
Ubuntu 26.04 x86-64 server with KVM, private networking and passwordless sudo, run
`scripts/one-host.sh --disposable /tmp/cut-results` from this checkout. It installs kernel
modules and services, mounts a sparse test volume and changes networking. Discard the VM
afterward. See [the installer](scripts/one-host.sh) for exact checks.

On an otherwise idle test cluster with the service installed, from this checkout:

```sh
scripts/prove.sh /tmp/cut-results
```

This makes a three-machine ledger and deliberately waits between captures, first with Cut
and then without. The script fails on a sound control, a silent link, a missing round or
an unexplained balance error. It also compares the TCP endpoints and machine addresses of a
separate fork with its parent, audits both and cleans up. Give it a **new** output directory.

Without a server, recompute the [recorded results](evidence/) with Python 3.10 or newer.

```sh
python3 evidence/summary.py
python3 tools/proof.py evidence/proof
python3 tests/test_proof.py
```

### Measured on virtax 0.1.26

| Test | Cut | Sequential | Burst | Pause all |
| --- | ---: | ---: | ---: | ---: |
| Ledger, three machines | 11/11 | 0/6 | 2/2 | 1/1 |
| Ledger, eight machines | 2/2 | 0/1 | — | — |
| **All ledger rounds** | **13/13** | **0/7** | **2/2** | **1/1** |
| Stock etcd, counter check | 4/4 | 0/4 | — | — |

The table counts successful forks over attempts. A dash means untested here.
All completed proof rounds from this build are pooled by workload and mode, including
the first run. [Versions and environment](evidence/baseline/versions.log).
See [the paired run](evidence/proof/session.log), [the wider suite](evidence/baseline/run.log)
and the [evidence guide](evidence/README.md).
Each plain capture waits until the preceding point is ready. Burst asks for the points
back to back. Pausing all members, capturing and resuming is a useful alternative.
All three controls also get Cut's address remapping. A bad ledger's final imbalance includes
transfers sent **after** the fork woke while connections were stalled. It measures the
broken fork at audit time. It does not measure the gap at capture.

**A failure we kept.** The 26 December implementation passed **0 of 5** eight-member
rounds. [Raw failures](evidence/archive/sdk-0.1.16/earlier/26-december/ledger-8-cut-0.json).
An output drop could return an error to the local sender and break a connection during
the handshake. The replacement diverts held packets into a local sink. The earlier builds
are [archived separately](evidence/archive/sdk-0.1.16/). We cannot establish the server
version for each one. We do not use the old etcd losses as evidence against sequential
captures because [virtax #1987](https://github.com/boxd-sh/virtax/issues/1987) could
separate disk state from memory before 0.1.20.

### What counts as a pass

* **Ledger.** Every stream carried acknowledgements and made progress in the fork. All
  messages settled. All balances and per-link books agree. No gaps, errors or replacements
  of established connections were reported. See [audit](src/ledger.rs).
* **Stock etcd.** [Three etcd members and one writer](examples/etcd/etcd.toml) share a cut.
  The checker asks the fork for each writer's latest counter and checks it against the
  acknowledged and in-progress writes. It also checks cluster membership, leadership and
  term. This is a counter test. It cannot prove durability of every individual operation,
  and a failed read does not tell us how many writes were lost.
  One of the four held forks still had two pending requests when checked. All four
  sequential forks had pending requests. The original also recorded errors or reconnects.
  The checker samples the parent later and can mask reconnects. We claim no uninterrupted
  etcd sessions. [Results](evidence/baseline/etcd-cut-1.json).
* **Failure paths.** [The cluster suite](tests/cluster.sh) kills a caller, lets a lease
  expire, interleaves two holds, tries a real address, forges point labels and exercises
  half-open sockets and connections closed with bytes still outstanding.
  [Service](evidence/baseline/cluster-service.log) and
  [shell](evidence/baseline/cluster-exec.log) logs include a branch of a branch.

### Time and scope

Across [all four three-machine Cut rounds with no added gap](evidence/baseline/ledger-3-cut-0.json),
median hold request through release was **3,297 ms** (2,828 to 6,351). Network creation
through fork start and map setup took **5,178 ms** (4,750 to 6,586).

Those are wall-clock intervals on two shared vCPUs in a nested Ubuntu VM, including cold
rounds. They exclude the wait for traffic to resume. The guest clocks advance. Expect
retransmission delays and application timeouts. The etcd example raises the election
timeout. A client or a peer can still give up.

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
vx-cut ledger up --name book --nodes 3 --via service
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
vx-cut up examples/etcd/etcd.toml --via service
vx-cut prove etcd --rounds 3 --run-ms 3000 --out etcd.json -- examples/etcd/check.sh
vx-cut destroy etcd
```

The checker gets the fork's name as its last argument. Exit zero for success and print a
JSON verdict on the last line. `prove` is an experiment runner. Inspect its JSON for failures
even on a successful process exit. `scripts/prove.sh` makes the ledger comparison a pass/fail test.
Use a **dedicated** cluster. The experiment runner removes environments named with the
`ENV-proof-` prefix left by previous trials. Avoid concurrent work.

### Find a regression

`keep` retains a history. `bisect` tests the endpoints and forks intermediate cuts, then
prints commands to reopen the last good and first bad states. Use a deterministic check with
a single transition from good to bad. [An actual search](evidence/baseline/bisect-1.log).

```sh
vx-cut ledger up --name search --nodes 3
vx-cut keep search --every-s 7 --take 8 &
pid=$!
sleep 25
vx-cut ledger fault search n2
wait "$pid"
vx-cut ledger bisect search
vx-cut ls
```

Remove the example with `vx-cut destroy search` and `vx-cut forget ID` for each retained
cut. Destroying an environment leaves its history available.

## Why the cut works

Consider a packet from A recorded by B's snapshot. It left A before A's hold, which was
confirmed before **any** snapshot. A's snapshot therefore includes the send. A packet
still in flight can be absent at B. This preserves causal order. Guest clocks can differ.
Internal TCP recovery depends on retransmission. The guest kernel caps its
retransmission timeout and raises retry counts, affecting all TCP sockets on that machine.
[The service](guestd/src/main.rs) uses an nftables output route to redirect peer packets to
a loopback sink. A second route avoids a transient no-route error during startup.

A capture lease belongs to one cut. The release must be confirmed by its owner. If the
coordinator dies before sealing, normal forks refuse the unfinished set. A held fork checks its wake state
before changing the maps, including the owner recorded in the snapshot. Traffic resumes
only after all members know the new addresses. An abandoned half-wired fork deliberately
stays silent. Inspect with `vx-cut ls` and destroy it. On an abandoned capture, wait for
the lease or use `vx-cut let-go NAME` after checking no other capture is active.
The labels on machines and points are the catalog. Use a trusted cluster and unique
names. Avoid concurrent administrative changes and reserve the proof name prefix.

## Limits

* One virtax network per member, boot disk only. Internal IPv4 unicast over the virtual
  addresses only. Direct peer real addresses are held too, but cannot be used for portable
  connections.
* The hold drops packets. UDP is **not preserved**. IPv6, multicast, forwarding and external
  services are outside the guarantee. A shared service outside the cut can break consistency.
* A passing audit is evidence for the stated workload. Arbitrary applications can reconnect,
  time out, or repeat side effects on services outside the fork. Keep test systems isolated.
* Single-worker measurements. No cross-host performance claim.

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
comparison against a control. No code was taken from those projects.

Cut is [Apache-2.0](LICENSE). [NOTICE](NOTICE) credits the adapted virtax guest protocol.
The Rust crates and the externally fetched images and packages retain their own licenses.
