# Recheck the observations

Run these from the repository root with Python 3.10 or newer.

```sh
python3 evidence/summary.py
python3 -m unittest discover -s tests
python3 tools/check_race.py --require-lifecycle evidence/lab/observed/race
python3 tests/mutations.py evidence/hosted/52598573587/parcels
```

The [summary](summary.py) reads the JSON records, verifies group seals and
recalculates ledger balances, link differences and counter ranges. It checks
the paired TCP endpoints, the cache replies, the UDP sequence numbers and
hashes, the bisection boundary and the integration logs. The [mutations](../tests/mutations.py)
exercise rejection paths on a temporary copy. No server is needed.

## Independent builds

Each run began with a fresh GitHub-hosted Ubuntu 26.04 runner and created
a disposable single-worker virtax 0.1.26 cluster. See the setup and KVM checks
in [one-host.sh](../scripts/one-host.sh). All four runs used the same runtime and lockfile. The last two runs add stricter
observation checks. The fourth also runs the bounded Rust delivery test. [Selected test lines](hosted/52599219106/tests.log) show the 43 Rust tests and 10 Python tests passing.

| GitHub run | Source | Terminal | Journal ledger | Paired ledger | Deliberate omission in C |
| --- | --- | --- | --- | --- | --- |
| [52595287282](https://github.com/Automationbot24x7/virtax-cut/actions/runs/52595287282) | `770a7a7` | [Log](hosted/52595287282/session.log) | [Rounds](hosted/52595287282/channel.json) | [Cut](hosted/52595287282/cut.json) · [Plain](hosted/52595287282/naive.json) | [20](hosted/52595287282/parcels/prediction.json) |
| [52596418649](https://github.com/Automationbot24x7/virtax-cut/actions/runs/52596418649) | `d972736` | [Log](hosted/52596418649/session.log) | [Rounds](hosted/52596418649/channel.json) | [Cut](hosted/52596418649/cut.json) · [Plain](hosted/52596418649/naive.json) | [23](hosted/52596418649/parcels/prediction.json) |
| [52598573587](https://github.com/Automationbot24x7/virtax-cut/actions/runs/52598573587) | `3e90f33` | [Log](hosted/52598573587/session.log) | [Rounds](hosted/52598573587/channel.json) | [Cut](hosted/52598573587/cut.json) · [Plain](hosted/52598573587/naive.json) | [18](hosted/52598573587/parcels/prediction.json) |
| [52599219106](https://github.com/Automationbot24x7/virtax-cut/actions/runs/52599219106) | `04ded58` | [Log](hosted/52599219106/session.log) | [Rounds](hosted/52599219106/channel.json) | [Cut](hosted/52599219106/cut.json) · [Plain](hosted/52599219106/naive.json) | [24](hosted/52599219106/parcels/prediction.json) |

Each [proof](../scripts/prove.sh) also starts a separate live service-mode
copy and compares the original and fork. The machine IDs and real IPs must all
differ. The virtual addresses and the four established TCP endpoints sampled
on n1 must match. Both ledgers must settle. These extra spot checks and the
fault injections do not add to the repeated ledger rounds. Generated workload
scripts and TOML are omitted from the copies of the artifacts here.

## Memcached race

Read the [actual commands](lab/observed/race/channel/sent.json),
[clients at capture](lab/observed/race/channel/exits.json),
[empty source cluster](lab/observed/race/channel/lifecycle.json),
[raw point labels](lab/observed/race/channel/labels.json) and
[predictions](lab/observed/race/channel/prediction.json).
Each run includes a second group in dropping mode.

The [one-shot program](../examples/race/claim.py) uses the
[Memcached UDP protocol](https://github.com/memcached/memcached/blob/master/doc/protocol.txt)
with `noreply`. Reads are over loopback TCP. After one setup write, one add
and two adds must produce `cmd_set` values of 2 and 3. The cache must keep
the first winner and show one increment even though its relay observed
**new** duplicates since the fork opened. The control is probed with fresh
writers only after recording the empty result.

The [first lab session](lab/session.log) supplies the interactive replay.
The first lab session and the first two hosted runs record the ordering in the
script and terminal. The [repeat](lab/observed/session.log) and the final
two hosted runs add PID checks for `claim.py`, a machine inventory between destruction
and restore, and ingress counters for both senders. Those counters include
retries. The per-link journal supplies the original transmission counts.
On the lab repeat, the offline CLI failed to parse its new flag after the live
run had finished. [The corrected checker](lab/observed/recheck.log) verified
those same files. Both command-line modes have regression tests.

## Longer lab run

[Versions](lab/suite/versions.log) · [Session](lab/suite/run.log) ·
[Unit tests](lab/suite/unit.log) · [Timing breakdown](lab/suite/timing.log)

One nested Ubuntu 26.04 worker with two shared vCPUs. Scripts and binaries
through `fb1a873`. The Rust implementation is unchanged since `93e4c10`.
See [suite.sh](../scripts/suite.sh) for exact commands. Per-round ledger
files are named `ledger-MEMBERS-MODE-GAP.json`. The [ownership trial](lab/suite/ownership.json)
is included as a separate two-member series. The 4,000 ms injected gap
and the eight-member runs are distinct from the three-member speed series.
For latency, the summary takes the largest observed source wall-clock ACK
interval across links in each round and the controller's elapsed time from
starting a fork to confirming progress on every link. No cold round is removed.
A timer includes scheduling delays and probes. A held interval and a client's
observation of silence can differ.

* [Channel](lab/suite/cluster-channel.log), [service](lab/suite/cluster-service.log)
  and [exec](lab/suite/cluster-exec.log) each exercised 28 cases. Expected
  refusals include overlapping holds, stale leases and invalid point sets.
  [Point readiness](lab/suite/ready.log) and [relabeling](lab/suite/seal.log)
  have separate tests.
* [Bisection](lab/suite/bisect.log) localized the injected fault on n2
  between the fourth and fifth snapshots out of eight.
* [etcd held](lab/suite/etcd-cut.json) and [etcd sequential](lab/suite/etcd-naive.json)
  compare each writer's latest value against the range from last acknowledged
  to last attempted. The held trials had 1, 0 and 2 pending writers. Only the
  middle trial passed the secondary test for no pending writers, no observed
  new errors or reconnects, and an unchanged term. The two methods also
  differ in transport. Use the matched ledger for a controlled comparison.

## Interpretation and earlier builds

The evidence checks internal agreement. The group seal is unkeyed and the
records are supplied with the code. For independent observations, fork the
public repository and run the workflow. To regenerate the static replay run
`python3 tools/site.py`, then `node tests/replay.cjs` with Node 22 or newer.

[0.1.16 tests](archive/sdk-0.1.16/), [0.1.26 baseline](archive/before-journals/),
[profiling and kernel probe](archive/profile-3a51d3e/) and
[development trials and failures](archive/journal-development/) are separate.
They use earlier code and are excluded from release figures.
