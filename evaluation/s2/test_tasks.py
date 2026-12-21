"""Self-tests proving every Stage 2 task fails initially and passes with its solution."""
import tempfile
import unittest
from pathlib import Path

try:
    from .tasks import TASKS, materialize
except ImportError:
    from tasks import TASKS, materialize


class Stage2TaskTests(unittest.TestCase):
    def test_all_tasks_fail_before_and_pass_after(self):
        self.assertEqual(len(TASKS), 12)
        categories = {t["category"] for t in TASKS.values()}
        self.assertEqual(
            categories,
            {"explore", "bugfix", "feature", "tool", "retrieve", "recover"},
        )
        for task_id, spec in TASKS.items():
            with tempfile.TemporaryDirectory() as td:
                wd = Path(td)
                materialize(task_id, wd)
                ok_before, detail_before = spec["verify"](wd, "")
                self.assertFalse(ok_before, f"{task_id} passed initially: {detail_before}")
                ans = spec["solution"](wd)
                ok_after, detail_after = spec["verify"](wd, ans)
                self.assertTrue(ok_after, f"{task_id} failed with solution: {detail_after}")


if __name__ == "__main__":
    unittest.main()
