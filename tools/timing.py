#!/usr/bin/env python3
"""Summarize CUT_TRACE=1 from a ledger prove command. Keep the cold run."""
import argparse
from pathlib import Path
from statistics import median

# Each label is measured from the start of a phase to the last dependent
# member, so the columns do not add per-member durations together.
PHASES = [
    ("hold barrier", "hold", "held"),
    ("all capture RPCs accepted", "held", "requested"),
    ("last point returned", "held", "capture-return"),
    ("original until running", "captured", "release-call"),
    ("original release", "captured", "released"),
    ("held through released", "hold", "released"),
    ("label seal", "seal", "sealed"),
    ("capture, precheck to end", "capture", "sealed"),
    ("original progress probe", "sealed", "original-probed"),
    ("fork precheck", "fork", "network"),
    ("network", "network", "network-ready"),
    ("fetch points", "network-ready", "point-ready"),
    ("disks since network ready", "network-ready", "disk-ready"),
    ("machines since network ready", "network-ready", "arrival"),
    ("last map after last arrival", "arrival", "wired"),
    ("fork release after maps", "wired", "fork-open"),
    ("fork incl. precheck", "fork", "fork-open"),
    ("fork to confirmed progress", "fork", "fork-probed"),
]


def parse(text):
    groups = []
    for line in text.splitlines():
        if not line.startswith("cut-trace\t"):
            continue
        _, us, event, name = line.split("\t")
        if event == "capture":
            groups.append({})
        if groups:
            # Only the original release belongs to the capture.
            if event.startswith("release") and "fork" in groups[-1]:
                event = "fork-" + event
            groups[-1].setdefault(event, {})[name] = int(us)
    if not groups or any("fork-probed" not in row for row in groups):
        raise ValueError("no complete trace or missing fork progress probe")
    return groups


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("trace", type=Path, nargs="+")
    args = p.parse_args()
    rows = [r for path in args.trace for r in parse(path.read_text(encoding="utf-8"))]
    print(f"{len(rows)} rounds, milliseconds        median       min       max")
    phases = PHASES.copy()
    if any("frozen" in r for r in rows):
        complete = sum(r.get("frozen", {}).keys() == r["requested"].keys() for r in rows)
        print(f"All disks observed before their points in {complete}/{len(rows)} rounds")
        if complete == len(rows):
            phases.insert(2, ("all boot disks ready", "held", "frozen"))
    for title, start, end in phases:
        times = [(max(r[end].values()) - max(r[start].values())) / 1000
                 for r in rows if start in r and end in r]
        if times and len(times) != len(rows):
            raise ValueError(f"partial trace for {title}")
        if times:
            print(f"{title:30} {median(times):9.1f} {min(times):9.1f} {max(times):9.1f}")


if __name__ == "__main__":
    main()
