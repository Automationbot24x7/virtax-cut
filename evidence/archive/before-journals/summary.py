#!/usr/bin/env python3
"""Pool recorded rounds for this build. Never walk the archive or discard the cold run."""
import re
import sys
from collections import defaultdict
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
from proof import audit_ok, count, read, require


def evidence(root):
    series = defaultdict(list)
    for path in sorted(root.rglob("*.json")):
        if "archive" in path.relative_to(root).parts:
            continue
        ledger = re.fullmatch(r"ledger-(\d+)-(\w+)-(\d+)(?:-\d+)?", path.stem)
        if ledger:
            nodes, mode, gap = ledger.groups()
        elif path.name in ("cut.json", "naive.json"):
            nodes, mode, gap = "3", path.stem, "200"
        elif re.fullmatch(r"etcd-(cut|naive)-\d+", path.stem):
            nodes, mode, gap = "etcd", path.stem.split("-")[1], "0"
        elif path.name in ("live.json", "copy.json", "live-3.json", "live-8.json"):
            require(audit_ok(read(path)), f"damaged live ledger {path}")
            continue
        else:
            continue
        rows = read(path)
        require(isinstance(rows, list) and rows, f"no rounds in {path}")
        for i, r in enumerate(rows, 1):
            require(r["round"] == i and r["mode"] == mode and r["gap_ms"] == int(gap),
                    f"mislabeled round {path} #{i}")
            if nodes == "etcd":
                a = r["audit"]
                good = (isinstance(a, dict) and a.get("ok") is True and
                        a.get("writes", 0) > 0 and a["members"] == 3 and a["leaders"] == 1 and
                        len(a["terms"]) == 1 and a["lost"] == a["ahead"] == 0)
            else:
                good = audit_ok(r["audit"]) and count(r["fork_talk_ms"]) and count(r["talk_ms"])
            require(good is r["ok"], f"verdict disagrees with audit {path} #{i}")
            series[nodes, mode, int(gap)].append(r)
    return series


def pooled(series):
    totals = defaultdict(list)
    for (nodes, mode, _), rows in series.items():
        totals["etcd" if nodes == "etcd" else "ledger", mode].extend(rows)
    return totals


def score(rows):
    return f"{sum(row['ok'] for row in rows)}/{len(rows)}"


def main(root):
    series = evidence(root)
    require(series, f"no results in {root}")
    for (nodes, mode, gap), rows in sorted(series.items()):
        if nodes == "etcd":
            answers = [r["audit"] for r in rows if r["audit"].get("members") == 3]
            detail = (f"{len(answers)} answered, "
                      f"{sum(bool(a['stuck']) for a in answers)} with a pending request")
        else:
            detail = f"max absolute imbalance {max(abs(r['audit']['off_by']) for r in rows):,}"
        print(f"{nodes:>4} {mode:6} gap {gap:4} ms   {score(rows):>6}   {detail}")
    print("\nPooled by mode")
    for (kind, mode), rows in sorted(pooled(series).items()):
        print(f"{kind:6} {mode:6} {score(rows):>6}")
    print("\nThree nodes, no added gap, cut only")
    rows = series["3", "cut", 0]
    if rows:
        for name, f in (
            ("hold through release", lambda r: sum(r["capture"][k] for k in
                                                 ("hold_ms", "capture_ms", "release_ms"))),
            ("start through maps", lambda r: r["fork_start_ms"] + r["fork_wire_ms"]),
        ):
            times = [f(r) for r in rows]
            print(f"{name:24} median {median(times):g} ms, range {min(times)}..{max(times)}")
    for path in sorted(root.glob("**/cluster-*.log")):
        if "archive" not in path.relative_to(root).parts:
            print(path.relative_to(root), path.read_text(encoding="utf-8").splitlines()[-1])


if __name__ == "__main__":
    main(Path(sys.argv[1]) if len(sys.argv) > 1 else HERE)
