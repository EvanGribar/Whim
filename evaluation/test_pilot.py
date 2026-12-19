import unittest
from unittest.mock import patch

from oracles import verify
import pilot


class PilotTests(unittest.TestCase):
    def test_queries(self):
        for name, good, bad in [
            ("stock", "SELECT sku FROM items WHERE stock < minimum ORDER BY sku",
             "SELECT sku FROM items WHERE stock <= minimum ORDER BY sku"),
            ("sales", "SELECT region, sum(cents) FROM orders WHERE paid=1 GROUP BY region ORDER BY region",
             "SELECT region, sum(cents) FROM orders GROUP BY region ORDER BY region")
        ]:
            self.assertTrue(verify(name, good, ["schema.sql"]))
            self.assertFalse(verify(name, good, []))
            for query in (bad, "DELETE FROM items", "SELECT 1; SELECT 2", "SELECT * FROM sqlite_master"):
                self.assertFalse(verify(name, query, ["schema.sql"]))

    def test_reads(self):
        self.assertTrue(verify("retry", "350", ["override.txt", "defaults.ini"]))
        self.assertFalse(verify("retry", "350", ["defaults.ini"]))
        self.assertTrue(verify("owner", "l@example.invalid", ["services.csv", "teams.csv"]))
        self.assertFalse(verify("owner", "wrong", ["services.csv", "teams.csv"]))
        self.assertFalse(verify("release", "r-827", ["prod.txt"]))
        self.assertTrue(verify("release", "r-827", ["prod.txt", "blue.json"]))

    def test_timeout(self):
        with patch.object(pilot, "request", side_effect=TimeoutError):
            row = pilot.attempt(1, "0.6", "sales", 0)
            self.assertEqual(row["verdict"], "timeout")
            self.assertEqual(row["turns"], [])

    def test_budget(self):
        call = dict(id="x", function=dict(name="read", arguments='{"path":"schema.sql"}'))
        response = dict(choices=[dict(message=dict(tool_calls=[call]), finish_reason="tool_calls")],
                        usage=dict(prompt_tokens=1, completion_tokens=2))
        with patch.object(pilot, "request", return_value=response):
            row = pilot.attempt(1, "0.6", "sales", 0)
            self.assertEqual(row["verdict"], "turn_limit")
            self.assertEqual(sum(e["repeated"] for e in row["events"]), 4)


    def test_report_rejects_mixed_or_incomplete_runs(self):
        from report import report
        with patch.object(pilot, "request", side_effect=TimeoutError):
            rows = [pilot.attempt(1, size, name, rep) for size in pilot.LOCK["models"]
                    for name in pilot.TASKS for rep in range(2)]
        with self.assertRaises(ValueError):
            report(rows[:-1])
        with self.assertRaises(ValueError):
            report(rows + [rows[0]])
        rows[0]["task_revision"] = "other"
        with self.assertRaises(ValueError):
            report(rows)
