"""Tests for observation spilling and prefix-stable context compaction."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from whim.context import ContextBudget, ObservationStore


class TestContext(unittest.TestCase):
    def test_observation_spill_and_reread(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            store = ObservationStore(Path(tmp) / "obs", inline_limit=200)
            big = "\n".join(f"line {i:03d} payload text" for i in range(1, 51))
            preview, obs_id = store.maybe_spill("exec", big)
            self.assertIsNotNone(obs_id)
            self.assertIn(obs_id, preview)  # type: ignore[arg-type]
            self.assertLess(len(preview), len(big))

            r = store.read_range(obs_id, 10, 12)  # type: ignore[arg-type]
            self.assertTrue(r.ok)
            self.assertIn("10: line 010", r.text)
            self.assertIn("12: line 012", r.text)

    def test_small_observation_stays_inline(self) -> None:
        store = ObservationStore(None, inline_limit=200)
        text, obs_id = store.maybe_spill("read", "short output")
        self.assertEqual(text, "short output")
        self.assertIsNone(obs_id)

    def test_compact_preserves_prefix_and_recent_tail(self) -> None:
        budget = ContextBudget(max_tokens=300, compact_ratio=0.5, keep_recent_messages=2)
        msgs = [
            {"role": "system", "content": "sys"},
            {"role": "user", "content": "task"},
            {"role": "assistant", "content": None, "tool_calls": []},
            {"role": "tool", "tool_call_id": "1", "content": "old header\n" + ("x" * 1000)},
            {"role": "assistant", "content": None, "tool_calls": []},
            {"role": "tool", "tool_call_id": "2", "content": "recent output " + ("y" * 100)},
        ]
        compacted = budget.compact_in_place(msgs, [])
        self.assertEqual(compacted, 1)
        self.assertEqual(msgs[0]["content"], "sys")
        self.assertEqual(msgs[1]["content"], "task")
        self.assertTrue(msgs[3]["content"].startswith("[compacted] old header"))
        self.assertTrue(msgs[5]["content"].startswith("recent output"))


if __name__ == "__main__":
    unittest.main()
