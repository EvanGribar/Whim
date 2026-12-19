"""Tests for deterministic repeated-action and search-streak loop detection."""

from __future__ import annotations

import unittest

from whim.loop_guard import LoopGuard, canonical_fingerprint
from whim.tools import ERR_EDIT_MISS, ERR_EMPTY_SEARCH, ToolOutput


class TestLoopGuard(unittest.TestCase):
    def test_exec_cmd_whitespace_normalized_fingerprint(self) -> None:
        fp1 = canonical_fingerprint("exec", {"cmd": "grep   -rn  foo  ."})
        fp2 = canonical_fingerprint("exec", {"cmd": "grep -rn foo ."})
        self.assertEqual(fp1, fp2)

    def test_repeated_identical_failed_edit_blocks_then_stops(self) -> None:
        g = LoopGuard(max_identical_repeats=2)
        args = {"path": "app.py", "old": "bad", "new": "good"}

        self.assertEqual(g.pre_check("edit", args).action, "allow")
        g.record("edit", args, ToolOutput(ok=False, text="miss", error_class=ERR_EDIT_MISS))

        # Second identical call without any mutation is blocked immediately.
        d2 = g.pre_check("edit", args)
        self.assertEqual(d2.action, "block")
        self.assertGreaterEqual(g.interventions, 1)

        # Simulate another failure recorded (if caller bypassed or retried).
        g.record("edit", args, ToolOutput(ok=False, text="miss", error_class=ERR_EDIT_MISS))
        d3 = g.pre_check("edit", args)
        self.assertEqual(d3.action, "stop")

    def test_mutation_resets_stale_block(self) -> None:
        g = LoopGuard()
        args = {"path": "app.py", "old": "x", "new": "y"}
        g.record("edit", args, ToolOutput(ok=False, text="miss", error_class=ERR_EDIT_MISS))
        self.assertEqual(g.pre_check("edit", args).action, "block")

        # Successful write advances epoch, allowing retry.
        g.record("write", {"path": "app.py", "content": "x"}, ToolOutput(ok=True, text="wrote"))
        self.assertEqual(g.pre_check("edit", args).action, "allow")

    def test_low_yield_search_streak_nudges_then_stops(self) -> None:
        g = LoopGuard(search_streak_nudge=3, search_streak_stop=5)
        decisions = []
        for i in range(5):
            args = {"cmd": f"grep term{i} ."}
            d = g.record("exec", args, ToolOutput(ok=True, text="exit 0 (5ms)\n(no output)", error_class=ERR_EMPTY_SEARCH))
            decisions.append(d.action)
        self.assertEqual(decisions, ["allow", "allow", "nudge", "nudge", "stop"])

    def test_global_consecutive_error_streak_stops(self) -> None:
        g = LoopGuard(max_consecutive_errors=3)
        self.assertEqual(g.record("exec", {"cmd": "a"}, ToolOutput(ok=False, text="err")).action, "allow")
        self.assertEqual(g.record("exec", {"cmd": "b"}, ToolOutput(ok=False, text="err")).action, "allow")
        self.assertEqual(g.record("exec", {"cmd": "c"}, ToolOutput(ok=False, text="err")).action, "stop")


if __name__ == "__main__":
    unittest.main()
