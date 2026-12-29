# Profiling before optimizations

Virtax 0.1.26, rules 14, one nested worker. Code `3a51d3e`, the pre-optimization
service with opt-in timing. These are development runs outside the final series.

* `profile1/` contains every round from
  `CUT_TRACE=1 CUT_PROBE_DISK=1 vx-cut ledger prove timing --rounds 5 --gap-ms 0 --mode cut`
  on three machines. The extra observation never releases the network. The clock starts in the CLI.
  Recompute the timing breakdown with `python3 tools/timing.py PATH/TO/trace.log`.
* `probe-net/` records a separate capability check in a disposable guest. Installed
  iproute2 and iproute2-tc, brought up a TUN device, set an IPv6 address, tried
  `tc qdisc add dev cuttest root plug` and then `tc qdisc add dev cuttest root pfifo limit 256`.
  Compared `/sys/kernel/virtax/restored` and the kernel resume message before capture,
  after capture and in the fork.
* `red-ledger/` records deliberately failing regression tests just before the next
  fixes. The progress comparison was extracted without changing its logic to exercise it
  directly. The live burst check found two done labels before readiness. No cluster objects
  remained. Local build paths and trailing whitespace in terminal output were omitted.
