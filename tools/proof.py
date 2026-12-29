#!/usr/bin/env python3
"""Check a pair of live ledger runs. Also usable offline on the JSON artifacts."""
import argparse
import json
import re
from pathlib import Path

LINK = re.compile(r"n(\d+)->n(\d+): sent (\d+) worth (\d+), received (\d+) worth (\d+)")


def require(condition, why):
    if not condition:
        raise ValueError(why)


def count(value):
    return type(value) is int and value >= 0


def audit_ok(a):
    require(isinstance(a, dict), "missing ledger audit")
    require(count(a.get("transfers")) and a["transfers"] > 0, "no transfers")
    require(type(a.get("off_by")) is int, "no balance")
    require(a.get("idle") == [], "idle link")
    require(all(isinstance(a.get(k), list) for k in ("errors", "reconnected", "torn")),
            "missing link data")
    require(type(a.get("settled")) is bool, "missing settlement result")
    delta = 0
    links = set()
    for link in a["torn"]:
        match = LINK.fullmatch(link) if isinstance(link, str) else None
        require(match, "missing sender/receiver detail")
        src, dst, sn, sent, rn, received = map(int, match.groups())
        require(src != dst and (src, dst) not in links, "bad link identity")
        require((sn, sent) != (rn, received), "equal totals called torn")
        links.add((src, dst))
        delta += received - sent
    require(delta == a["off_by"], "link deltas do not explain the balance")
    sound = a["settled"] and not (links or a["off_by"] or a["errors"] or a["reconnected"])
    require(a.get("ok") is sound, "ledger verdict contradicts counters")
    return sound


def check_ledger(rows, mode, gap, expected, *, control=False):
    require(isinstance(rows, list) and len(rows) == expected and expected > 0,
            f"expected {expected} completed rounds of {mode}")
    for i, r in enumerate(rows, 1):
        at = f"{mode} round {i}"
        require(isinstance(r, dict) and r.get("round") == i and r.get("mode") == mode
                and r.get("gap_ms") == gap, f"{at}: wrong round, mode or gap")
        capture = r.get("capture")
        require(isinstance(capture, dict) and
                all(count(capture.get(k)) for k in ("hold_ms", "capture_ms", "release_ms")) and
                all(count(r.get(k)) for k in ("fork_start_ms", "fork_wire_ms", "talk_ms")),
                f"{at}: missing timing or silent original")
        a = r.get("audit")
        sound = audit_ok(a)
        require(r.get("ok") is (sound and count(r.get("fork_talk_ms"))),
                f"{at}: verdict contradicts liveness or audit")
        if control:
            require(mode == "naive" and not sound and a["off_by"] and a["torn"],
                    f"{at}: no demonstrated ledger imbalance in the control")
        else:
            require(r["ok"], f"{at}: fork did not pass")


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--rounds", type=int, default=2)
    parser.add_argument("--gap-ms", type=int, default=200)
    parser.add_argument("--channel-only", action="store_true")
    args = parser.parse_args()
    if args.channel_only:
        rows = read(args.directory / "channel.json")
        check_ledger(rows, "cut", 0, 3)
        require(all(r["witness"]["via"]=="channel" for r in rows),"expected packet journals")
        print("All three channel forks passed.")
        return
    for mode in ("cut", "naive"):
        rows = read(args.directory / f"{mode}.json")
        check_ledger(rows, mode, args.gap_ms, args.rounds, control=mode == "naive")
        print(f"{mode}   {len(rows)} forks   balance errors",
              " ".join(f"{r['audit']['off_by']:+,}" for r in rows))
    require(audit_ok(read(args.directory / "live.json")), "original damaged")
    require(audit_ok(read(args.directory / "copy.json")), "copy damaged")
    print("Every held fork passed. Every plain fork broke conservation. Original sound.")


if __name__ == "__main__":
    main()
