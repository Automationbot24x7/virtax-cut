# Recheck a result

[Lab session](lab/session.log) on virtax 0.1.26, cluster build 8879778c328afbbf,
rules 14. One worker on two shared vCPUs in a nested Ubuntu 26.04 VM.
The guest and CLI source are at `93e4c10`, with the in-flight race at `ce52620`.
Read [the submitted commands](lab/race/channel/sent.json), the
[stored point labels](lab/race/channel/labels.json) and the
[prediction](lab/race/channel/prediction.json). Run from the repository root.

```sh
python3 tools/check_race.py evidence/lab/race
```

Each race directory includes both the packet journal and its dropping control.
The applications use the [Memcached UDP protocol](https://github.com/memcached/memcached/blob/master/doc/protocol.txt)
with `noreply`. The visit counter uses one setup write over loopback. All observations
are read over loopback, including the value between the two deliveries. The clients
used by the positive control start only after recording the empty result.

The scripts are experiments, not attestations. They check internal agreement of
the raw records. Run the workflow yourself to obtain evidence independent of this
checkout. [Earlier builds](archive/) are separate, including the
[unmodified pre-journal baseline](archive/before-journals/) and the
[0.1.16 SDK experiments](archive/sdk-0.1.16/).
