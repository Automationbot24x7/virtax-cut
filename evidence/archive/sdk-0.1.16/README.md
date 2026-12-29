# Historical runs through 27 December

The original client and Rust lockfile used virtax **0.1.16**. The cluster was installed with
`version = "latest"`. Changing the guest image could also change the server version. The
surviving host was running rules 12 with a 0.1.23 module when it was retired. The old logs
do not establish the server build for every round. Treat the server version as unknown.

In particular, a point could pair memory with an older disk in virtax 0.1.11 through 0.1.19.
[Issue 1987](https://github.com/boxd-sh/virtax/issues/1987) and the
[0.1.20 release notes](https://github.com/boxd-sh/virtax/releases/tag/v0.1.20) explain the fix.
Do not attribute these old etcd losses to capture skew. None of this directory is pooled
with the pinned runs.

The root of this archive holds the ledger, long holds and cluster exercises from
`be3f0d2`, plus the etcd and bisect runs from `99da685`. The preceding rounds in
[earlier](earlier/) include the [eight-member failure](earlier/26-december/ledger-8-cut-0.json)
and the failed search. The progression and attribution are recorded in Git history.
The old `summary.py` is retained for replay only.
