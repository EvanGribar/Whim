"""Tests for Whim's compact tools, structured recovery, and progressive registry."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

from whim.tools import (
    ERR_EDIT_AMBIGUOUS,
    ERR_EDIT_MISS,
    ERR_EMPTY_SEARCH,
    ERR_EXEC_FAIL,
    ERR_NOT_FOUND,
    ERR_PATH_BOUNDARY,
    ToolContext,
    create_default_registry,
)


class TestTools(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.reg = create_default_registry()
        self.ctx = ToolContext(workspace=self.root, registry=self.reg)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def test_compact_default_schema_budget(self) -> None:
        import json

        schemas = self.reg.active_schemas()
        names = [s["function"]["name"] for s in schemas]
        self.assertEqual(names, ["read", "edit", "write", "find", "exec"])
        self.assertLess(len(json.dumps(schemas, separators=(",", ":"))), 1_400)
        inactive = [s.name for s in self.reg.inactive_specs()]
        self.assertIn("read_obs", inactive)
        self.assertIn("load_tools", inactive)

    def test_write_read_edit_roundtrip(self) -> None:
        w = self.reg.execute(self.ctx, "write", {"path": "src/calc.py", "content": "def add(a, b):\n    return a - b\n"})
        self.assertTrue(w.ok)

        r = self.reg.execute(self.ctx, "read", {"path": "src/calc.py"})
        self.assertTrue(r.ok)
        self.assertIn("2:     return a - b", r.text)

        e = self.reg.execute(
            self.ctx,
            "edit",
            {"path": "src/calc.py", "old": "return a - b", "new": "return a + b"},
        )
        self.assertTrue(e.ok)
        self.assertIn("+    return a + b", e.text)
        self.assertIn("return a + b", (self.root / "src/calc.py").read_text(encoding="utf-8"))

    def test_read_missing_suggests_siblings(self) -> None:
        (self.root / "defaults.ini").write_text("[app]\n", encoding="utf-8")
        r = self.reg.execute(self.ctx, "read", {"path": "default.ini"})
        self.assertFalse(r.ok)
        self.assertEqual(r.error_class, ERR_NOT_FOUND)
        self.assertIn("defaults.ini", r.text)

    def test_edit_miss_returns_closest_region(self) -> None:
        (self.root / "app.py").write_text("def greet(name):\n    print('hello', name)\n    return True\n", encoding="utf-8")
        e = self.reg.execute(
            self.ctx,
            "edit",
            {"path": "app.py", "old": "def greet(name):\n    print('hi', name)", "new": "pass"},
        )
        self.assertFalse(e.ok)
        self.assertEqual(e.error_class, ERR_EDIT_MISS)
        self.assertIn("Closest region", e.text)
        self.assertIn("print('hello', name)", e.text)

    def test_edit_ambiguous_lists_lines(self) -> None:
        (self.root / "dup.py").write_text("x = 1\ny = 2\nx = 1\n", encoding="utf-8")
        e = self.reg.execute(self.ctx, "edit", {"path": "dup.py", "old": "x = 1", "new": "x = 2"})
        self.assertFalse(e.ok)
        self.assertEqual(e.error_class, ERR_EDIT_AMBIGUOUS)
        self.assertIn("L1", e.text)
        self.assertIn("L3", e.text)

    def test_find_glob_regex_and_empty_hint(self) -> None:
        (self.root / "docs" / "migrations").mkdir(parents=True)
        (self.root / "docs" / "migrations" / "2025-auth.md").write_text(
            "Migrate /v1/legacy-auth -> /v2/token\n", encoding="utf-8"
        )
        (self.root / ".git").mkdir()
        (self.root / ".git" / "config").write_text("legacy-auth ignored\n", encoding="utf-8")

        hit = self.reg.execute(self.ctx, "find", {"pattern": "legacy-auth"})
        self.assertTrue(hit.ok)
        self.assertIn("docs/migrations/2025-auth.md:1:", hit.text)
        self.assertNotIn(".git", hit.text)

        miss = self.reg.execute(self.ctx, "find", {"pattern": "does_not_exist_xyz"})
        self.assertTrue(miss.ok)
        self.assertEqual(miss.error_class, ERR_EMPTY_SEARCH)
        self.assertIn("Sample files", miss.text)

    def test_exec_and_boundary(self) -> None:
        bad = self.reg.execute(self.ctx, "read", {"path": "../secret.txt"})
        self.assertFalse(bad.ok)
        self.assertEqual(bad.error_class, ERR_PATH_BOUNDARY)

        fail = self.reg.execute(self.ctx, "exec", {"cmd": f'"{sys.executable}" -c "import sys; sys.exit(3)"'})
        self.assertFalse(fail.ok)
        self.assertEqual(fail.error_class, ERR_EXEC_FAIL)
        self.assertEqual(fail.exit_code, 3)

    def test_progressive_load_tools(self) -> None:
        res = self.reg.execute(self.ctx, "load_tools", {"names": ["read_obs"]})
        self.assertTrue(res.ok)
        active = [s.name for s in self.reg.active_specs()]
        self.assertIn("read_obs", active)


if __name__ == "__main__":
    unittest.main()
