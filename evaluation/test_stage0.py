import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import stage0 as s


class ProtocolTests(unittest.TestCase):
    def test_suite(self):
        tasks = s.fixtures()
        self.assertEqual(len(tasks), 12)
        for task in tasks:
            with self.subTest(task=task["id"]):
                original = task["files"].copy()
                record = s.run(task, "test")
                self.assertEqual(task["files"], original)
                self.assertEqual(record["verdict"]["status"], "pass")
                self.assertIsNone(record["usage"]["input_tokens"])
                self.assertGreaterEqual(record["timing"]["wall_ms"], record["timing"]["tool_ms"])

    def test_bad_outcomes(self):
        tasks = {t["id"]: t for t in s.fixtures()}
        self.assertFalse(s.verify(tasks["discover"], tasks["discover"]["files"], "wrong", []))
        self.assertFalse(s.verify(tasks["nested"], {"port":"81","dev/port":"8000"}, None, []))
        self.assertFalse(s.verify(tasks["network"], {}, None, []))
        self.assertFalse(s.verify(tasks["inclusive"], tasks["inclusive"]["files"], None, []))

    def test_permissions(self):
        for key in ["../x", "/x", "C:/x", r"..\x", "x/../y", "x:stream"]:
            files = {key: "unchanged"}
            for action in [["read", key], ["write", key, "modified"]]:
                self.assertEqual(s.operate(files, [key], action), ("denied", None))
            self.assertEqual(files[key], "unchanged")
        self.assertEqual(s.operate({}, [], ["unknown"]), ("denied", None))

    def test_observations(self):
        files = {"b":"two","a":"one"}
        self.assertEqual(s.operate(files, [], ["read", "b"]), ("ok", "two"))
        self.assertEqual(s.operate(files, [], ["list"]), ("ok", ["a","b"]))

    def test_replay(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "trace.jsonl"
            records = [s.run(t, "test") for t in s.fixtures()]
            bad = s.run(dict(s.fixtures()[0], steps=[]), "test")
            records.append(bad)
            data = "".join(json.dumps(r) + "\n" for r in records)
            self.assertNotIn("def span", data)
            path.write_text(data, encoding="utf8")
            with patch.object(s, "operate", side_effect=AssertionError):
                self.assertEqual(s.replay(path), dict(attempts=13, passed=12, failed=1,
                    calls=31, failures=6, denied=4, repeated_reads=1))
            records[0]["tools"]["calls"] += 1
            path.write_text(json.dumps(records[0]), encoding="utf8")
            with self.assertRaises(ValueError):
                s.replay(path)
