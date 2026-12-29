"""Try to turn a missing, stale or unrelated failure into a green proof."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import proof


def sample(mode="cut"):
    row = dict(round=1, mode=mode, gap_ms=200, capture=dict(hold_ms=3, capture_ms=5, release_ms=1),
               fork_start_ms=10, fork_wire_ms=5, talk_ms=4, fork_talk_ms=5, ok=True,
               audit=dict(ok=True, settled=True, off_by=0, torn=[], errors=[], idle=[],
                          reconnected=[], transfers=123))
    if mode == "naive":
        row["ok"] = False
        row["fork_talk_ms"] = None
        row["audit"].update(ok=False, settled=False, off_by=-10,
                            torn=["n2->n1: sent 3 worth 15, received 1 worth 5"])
    return row


class Proof(unittest.TestCase):
    def verify(self, rows, mode="cut", n=1):
        proof.check_ledger(rows, mode, 200, n, control=mode == "naive")

    def test_accepts_matched_pair(self):
        self.verify([sample()])
        self.verify([sample("naive")], "naive")

    def test_no_short_or_repeated_run(self):
        for rows in ([], [sample()], [sample(), sample()]):
            with self.assertRaises(ValueError):
                self.verify(rows, n=2)

    def test_no_wrong_mode_or_gap(self):
        for patch in ({"mode": "pause"}, {"gap_ms": 0}):
            with self.assertRaises(ValueError):
                self.verify([sample() | patch])

    def test_dont_trust_the_verdict(self):
        for patch in (dict(idle=["a"]), dict(errors=["reset"]), dict(reconnected=["n1"]),
                      dict(settled=False), dict(transfers=0), dict(off_by=1), dict(ok=False)):
            bad = sample()
            bad["audit"].update(patch)
            with self.subTest(patch=patch), self.assertRaises(ValueError):
                self.verify([bad])
        for key in ("talk_ms", "fork_talk_ms", "ok", "audit"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.verify([sample() | {key: None}])

    def test_control_needs_measurable_damage(self):
        for patch in (dict(torn=[]), dict(torn=["not a transfer"]), dict(off_by=0),
                      dict(idle=["n2->n1"]), dict(transfers=0), dict(off_by=-9)):
            bad = sample("naive")
            bad["audit"].update(patch)
            with self.subTest(patch=patch), self.assertRaises(ValueError):
                self.verify([bad], "naive")
        with self.assertRaises(ValueError):
            self.verify([sample() | {"mode": "naive"}], "naive")


if __name__ == "__main__":
    unittest.main()
