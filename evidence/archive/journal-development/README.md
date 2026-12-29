# Development trials on virtax 0.1.26

These trials predate the final guest and proof. They are kept apart from the
release series. They used one nested worker. Most logs use UTC. Terminal whitespace
has been trimmed and generated client scripts and image specs omitted.

* `early-three/` follows the [initial profile](../profile-3a51d3e/).
  Boot disk readiness, timings, then multiple copies of a single point group.
* `relay-pilot/` covers the first packet journals. Includes failing Rust tests,
  the accepted relabelled control (redseal), a failed nftables command (parcel1),
  the corrected stream trial (parcel2), and memory experiments. Startup at
  64 MiB was interrupted. There is no ledger verdict for it.
* `racepilot/` has an earlier cache experiment and the unsuccessful first
  adaptation of the integration tests. Some tests assumed the real addresses
  were reachable or that a journal could be captured without a hold.
* `redgreen/` includes the stale audit, etcd and cleanup regressions, the
  corrected channel integration run and another early race. In these earlier
  races sends were made into a hold. They cannot demonstrate the later
  experiment where the senders have already transmitted before the hold.
* `journalprep/` includes the post-fence queue regression and the short proof
  rehearsal before the last guest change. These numbers are outside the final
  series. The guest now also recomputes its local tail digest before opening.

There were also two aborted race launches before the recorded races, with
empty output and no observations. A guest deployment attempt failed at config
parsing. Only completed installs and runs generate experiment results.
