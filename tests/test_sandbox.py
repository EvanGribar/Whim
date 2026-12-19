"""Tests for workspace path containment and bounded subprocess execution."""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from pathlib import Path

from whim.sandbox import PathBoundaryError, filtered_env, resolve_in_workspace, run_command


class TestSandbox(unittest.TestCase):
    def test_resolve_inside_workspace(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            p = resolve_in_workspace(root, "src/app.py")
            self.assertEqual(p, (root / "src" / "app.py").resolve(strict=False))

    def test_reject_parent_traversal(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "ws"
            root.mkdir()
            with self.assertRaises(PathBoundaryError):
                resolve_in_workspace(root, "../outside.txt")

    def test_reject_empty_path(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(PathBoundaryError):
                resolve_in_workspace(Path(tmp), "   ")

    def test_filtered_env_strips_secrets(self) -> None:
        old = os.environ.get("TEST_WHIM_API_KEY")
        os.environ["TEST_WHIM_API_KEY"] = "super-secret"
        try:
            env = filtered_env({"WHIM_SAFE": "1"})
            self.assertNotIn("TEST_WHIM_API_KEY", env)
            self.assertEqual(env["WHIM_SAFE"], "1")
        finally:
            if old is None:
                os.environ.pop("TEST_WHIM_API_KEY", None)
            else:
                os.environ["TEST_WHIM_API_KEY"] = old

    def test_run_command_stdout_and_exit_code(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cmd = f'"{sys.executable}" -c "print(42)"'
            res = run_command(cmd, Path(tmp), timeout_s=10)
            self.assertEqual(res.exit_code, 0)
            self.assertFalse(res.timed_out)
            self.assertIn("42", res.stdout)

    def test_run_command_timeout(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cmd = f'"{sys.executable}" -c "import time; time.sleep(5)"'
            res = run_command(cmd, Path(tmp), timeout_s=0.6)
            self.assertTrue(res.timed_out)
            self.assertEqual(res.exit_code, -1)


if __name__ == "__main__":
    unittest.main()
