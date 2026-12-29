#!/usr/bin/env python3
"""The numbers in the README's tables, worked out from the recorded rounds beside this file."""
import json
import pathlib
import re
from statistics import median

HERE = pathlib.Path(__file__).parent


def rounds(pattern):
    return [r for f in sorted(HERE.glob(pattern)) for r in json.loads(f.read_text("utf-8"))]


def good(rs):
    return f"{sum(r['ok'] for r in rs)} of {len(rs)}"


for name in ("3-cut-0", "3-cut-200", "8-cut-0", "3-naive-0", "8-naive-0", "3-pause-0", "3-burst-0"):
    rs = rounds(f"ledger-{name}.json")
    off = [abs(r["audit"]["off_by"]) for r in rs if r.get("audit")]
    again = sum(bool(r["audit"]["reconnected"]) for r in rs if r["ok"])
    span = median(r["capture"]["capture_ms"] for r in rs)
    print(f"ledger {name:10} sound {good(rs):9} worst error {max(off):>11,}  "
          f"sound but reconnected {again}  captures {span:.0f} ms")

for mode in ("cut", "naive"):
    sets = [good(rounds(f.name)) for f in sorted(HERE.glob(f"etcd-{mode}-*.json"))]
    rs = rounds(f"etcd-{mode}-*.json")
    # A cluster that did not answer has no members in its status. Its reads failed, so what it lost
    # is not known, and the check counts every write as missing.
    seen = [r["audit"] for r in rs if r.get("audit") and r["audit"].get("members")]
    lost = [a["lost"] for a in seen if a.get("lost")]
    print(f"etcd {mode}: sound {good(rs)} (sets: {', '.join(sets)}); lost writes in {len(lost)} forks "
          f"({', '.join(map(str, lost)) or 'none'}); silent {len(rs) - len(seen)}")
    fine = [r["audit"] for r in rs if r["ok"]]
    if mode == "cut":
        print(f"  same term {sum(a['terms'] == a['parent_terms'] for a in fine)}, writer reconnected "
              f"{sum(bool(a['reconnects']) for a in fine)}, with requests still waiting "
              f"{sum(bool(a['stuck']) for a in fine)} (at most {max(a['stuck'] for a in fine)})")
        print(f"  fork: started {median(r['fork_start_ms'] for r in rs):.0f} ms, "
              f"new maps {median(r['fork_wire_ms'] for r in rs):.0f} ms")

rs = rounds("ledger-3-cut-0.json")
for what, of in (
    ("hold", lambda r: r["capture"]["hold_ms"]),
    ("capture", lambda r: r["capture"]["capture_ms"]),
    ("let go", lambda r: r["capture"]["release_ms"]),
    ("original talks again", lambda r: r["talk_ms"]),
    ("fork started", lambda r: r["fork_start_ms"]),
    ("fork given new maps", lambda r: r["fork_wire_ms"]),
    ("fork talks again", lambda r: r["fork_talk_ms"]),
):
    ms = [of(r) for r in rs if of(r) is not None]
    print(f"median of {len(ms)}: {what:22} {median(ms):6.0f} ms   (first {of(rs[0])}, most {max(ms)})")

for log in sorted(HERE.glob("bisect-*.log")):
    text = log.read_text("utf-8")
    took = [int(ms) for ms in re.findall(r"in (\d+) ms; \d+ kept", text)]
    bug = re.search(r"sent from (\S+) UTC", text)
    found = re.search(r"went wrong between (.*)", text)
    print(f"{log.stem}: bug at {bug and bug[1]}, {found and found[0]}; "
          f"first cut {took[0]} ms, later ones {min(took[1:])} to {max(took[1:])} ms")
