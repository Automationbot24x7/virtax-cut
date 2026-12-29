# Reading the experiment

The baseline is the Rust code at `5090b1c` with the same binaries through the paired
proof. [Versions](baseline/versions.log) includes the CLI revision, host package, cluster
build, rules, guest image and binary digests. One worker, nested hardware virtualization,
dev profile with debug information disabled. The ledger's default guest has 256 MiB.
The initial image pull, setup and cleanup are outside per-round timing.

* [Baseline log](baseline/run.log) and [unit tests](baseline/unit.log).
  The files named `ledger-MEMBERS-MODE-GAP.json` store every round in order. The gap
  is the extra delay in milliseconds between sequential captures. With no gap, Cut
  captures in parallel. The live files are checks of the originals.
* [Paired session](proof/session.log) from [scripts/prove.sh](../../../scripts/prove.sh).
  The JSON in `proof/` adds rounds to both 200 ms series. After that comparison a
  separate capture and fork are shown side by side in the members and sockets files.
  These one-off final audits and the failure suite are separate checks. They do not
  inflate the denominators for repeated proof rounds.
* [Clean installation](clean/preflight.log) from a Git archive of `6489201` on a fresh
  Ubuntu 26.04 VM. Ran `scripts/one-host.sh --disposable` with a new directory.
  The [paired comparison](clean/proof/session.log) adds two more rounds per method to
  the 200 ms series. It ran on a nested VM on the same physical host. There is no claim
  of a GitHub-hosted run here. The preflight file contains selected setup and test lines.
* [Stock etcd runs](baseline/etcd-cut-1.json) and [control](baseline/etcd-naive-1.json).
  The original writer's error count is sampled after forking. The old checker can turn a
  failed read into -1. Treat `lost` as a failed comparison, never a count of lost writes.
* [History search](baseline/bisect-1.log) lists the fault time, checks and reopen commands.
  [Service](baseline/cluster-service.log) and [exec](baseline/cluster-exec.log) test the
  two ways of addressing guests.
* [Older experiments](../sdk-0.1.16/) have different builds and are excluded.

For the archived build run `python3 evidence/archive/before-journals/summary.py` from the checkout. It pools the current rounds, checks
that the ledger balance error matches the sum of differences on torn links, and prints
the phase timing medians. It reports the control results even if a control passed.
`python3 tools/proof.py evidence/archive/before-journals/proof` is the stricter gate on the paired experiment.

The baseline's `talk_ms` and `fork_talk_ms` indicate a progress probe. Its timestamp
is sampled before the last read, so do not use these fields as latency benchmarks.
A null value for a ledger means the probe did not see progress on all streams.
The custom etcd check does not use that probe.
