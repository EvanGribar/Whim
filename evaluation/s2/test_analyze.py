"""Unit tests for Stage 2 trace analyzer validation and statistical rigor."""
from __future__ import annotations

import io
import json
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

try:
    from . import analyze
except ImportError:
    import analyze

S2_DIR = Path(__file__).resolve().parent


def _make_row(
    *,
    model_key: str = "4b",
    harness: str = "minimal",
    task_id: str = "bugfix-01",
    category: str = "bugfix",
    repeat: int = 0,
    passed: bool = True,
    total_tokens: int | None = 1000,
    wall_ms: float = 10000.0,
    task_revision: str = "rev-1",
    model_sha256: str = "sha-1",
    cache_prompt: bool | None = True,
) -> dict:
    return {
        "schema_version": 2,
        "run_id": f"{model_key}-{harness}-{task_id}-{repeat}",
        "model_key": model_key,
        "model_id": f"model-{model_key}",
        "model_sha256": model_sha256,
        "harness": harness,
        "harness_version": "1.0",
        "task_id": task_id,
        "category": category,
        "task_revision": task_revision,
        "repeat": repeat,
        "verdict": "pass" if passed else "wrong_answer",
        "passed": passed,
        "wall_ms": wall_ms,
        "turns_count": 2,
        "total_tokens": total_tokens,
        "cache_prompt": cache_prompt,
        "cache_n_total": 100 if cache_prompt else 0,
        "harness_peak_rss_kb": 10240,
        "tools": {"total_calls": 2, "repeated_reads": 0, "read_paths": []},
        "turns": [{"input_tokens": 300, "output_tokens": 50, "tool_count": 1}],
    }


class Stage2AnalyzeTests(unittest.TestCase):
    def test_complete_matrix_and_sufficient_n(self) -> None:
        rows = []
        for i in range(12):
            tid = f"task-{i:02d}"
            rows.append(_make_row(harness="minimal", task_id=tid, passed=(i < 9), total_tokens=1000 + i * 10, wall_ms=5000.0 + i * 100))
            rows.append(_make_row(harness="pi", task_id=tid, passed=(i < 6), total_tokens=2000 + i * 10, wall_ms=10000.0 + i * 100))

        result = analyze.analyze(rows)
        m = result["models"]["4b"]
        self.assertFalse(m["partial"])
        self.assertEqual(len(m["common_cells"]), 12)
        self.assertEqual(m["missing_by_harness"], {})

        hs_min = m["harness_summaries"]["minimal"]
        self.assertEqual(hs_min["passes"], 9)
        self.assertEqual(hs_min["n"], 12)
        self.assertEqual(hs_min["pass_rate_status"], "ok")
        self.assertIsNotNone(hs_min["tokens_dispersion"]["stdev"])
        self.assertIsNotNone(hs_min["wall_s_dispersion"]["stdev"])

        self.assertEqual(len(m["pairwise"]), 1)
        pw = m["pairwise"][0]
        self.assertEqual(pw["matched_n"], 12)
        self.assertEqual(pw["a_pass_b_fail"], 3)
        self.assertEqual(pw["a_fail_b_pass"], 0)
        self.assertEqual(pw["status"], "ok")
        self.assertAlmostEqual(pw["mcnemar_p"], 0.25, places=6)
        self.assertAlmostEqual(pw["token_delta_a_minus_b"]["mean"], -1000.0, places=6)
        self.assertAlmostEqual(pw["wall_s_delta_a_minus_b"]["mean"], -5.0, places=6)

    def test_rejects_missing_duplicate_and_mixed_metadata(self) -> None:
        base = [
            _make_row(harness="minimal", task_id="t1"),
            _make_row(harness="minimal", task_id="t2"),
            _make_row(harness="pi", task_id="t1"),
            _make_row(harness="pi", task_id="t2"),
        ]

        # Missing cell rejected by default
        with self.assertRaisesRegex(ValueError, "incomplete matrix.*pi=\\[t2 \\(r0\\)\\]"):
            analyze.analyze(base[:-1])

        # Duplicate cell rejected even with allow_partial=True
        with self.assertRaisesRegex(ValueError, "duplicate cell"):
            analyze.analyze(base + [base[0]], allow_partial=True)

        # Mixed task_revision rejected
        mixed_rev = [dict(r) for r in base]
        mixed_rev[0]["task_revision"] = "rev-other"
        with self.assertRaisesRegex(ValueError, "mixed task_revision"):
            analyze.analyze(mixed_rev, allow_partial=True)

        # Mixed model_sha256 rejected
        mixed_sha = [dict(r) for r in base]
        mixed_sha[0]["model_sha256"] = "sha-other"
        with self.assertRaisesRegex(ValueError, "mixed model_sha256"):
            analyze.analyze(mixed_sha, allow_partial=True)

        # Mixed cache_prompt rejected
        mixed_cache = [dict(r) for r in base]
        mixed_cache[0]["cache_prompt"] = False
        with self.assertRaisesRegex(ValueError, "mixed cache_prompt"):
            analyze.analyze(mixed_cache, allow_partial=True)

    def test_zero_pass_is_undef_and_empty_intersection_is_na(self) -> None:
        # Zero passes on complete matrix -> undef
        zero_rows = [
            _make_row(harness="minimal", task_id="t1", passed=False, total_tokens=500, wall_ms=4000.0),
            _make_row(harness="pi", task_id="t1", passed=False, total_tokens=1500, wall_ms=8000.0),
        ]
        res_zero = analyze.analyze(zero_rows)
        hs_min = res_zero["models"]["4b"]["harness_summaries"]["minimal"]
        self.assertEqual(hs_min["tokens_per_pass_status"], "undef")
        self.assertIsNone(hs_min["tokens_per_pass"])
        self.assertEqual(hs_min["pass_rate_status"], "inconclusive (small n)")
        report_zero = analyze.format_report(res_zero)
        self.assertIn("undef", report_zero)
        self.assertIn("inconclusive (small n)", report_zero)

        # Disjoint tasks with --allow-partial -> empty intersection -> n/a
        disjoint_rows = [
            _make_row(harness="minimal", task_id="t1", passed=True),
            _make_row(harness="pi", task_id="t2", passed=True),
        ]
        res_empty = analyze.analyze(disjoint_rows, allow_partial=True)
        m = res_empty["models"]["4b"]
        self.assertTrue(m["partial"])
        self.assertEqual(m["common_cells"], [])
        self.assertEqual(m["harness_summaries"]["minimal"]["tokens_per_pass_status"], "n/a")
        self.assertEqual(m["pairwise"], [])
        report_empty = analyze.format_report(res_empty)
        self.assertIn("n/a", report_empty)

    def test_wilson_mcnemar_and_deterministic_bootstrap(self) -> None:
        # Wilson score sanity checks
        self.assertIsNone(analyze.wilson_interval(0, 0))
        lo, hi = analyze.wilson_interval(5, 10)
        self.assertAlmostEqual(lo, 0.236593, places=5)
        self.assertAlmostEqual(hi, 0.763407, places=5)
        lo0, hi0 = analyze.wilson_interval(0, 10)
        self.assertEqual(lo0, 0.0)
        self.assertGreater(hi0, 0.25)

        # McNemar exact two-sided p-value checks
        self.assertEqual(analyze.mcnemar_exact_p(0, 0), 1.0)
        self.assertEqual(analyze.mcnemar_exact_p(3, 3), 1.0)
        self.assertAlmostEqual(analyze.mcnemar_exact_p(6, 0), 2.0 / 64.0, places=9)
        self.assertAlmostEqual(analyze.mcnemar_exact_p(1, 5), 2.0 * (1 + 6) / 64.0, places=9)

        # Deterministic bootstrap CI
        deltas = [-100.0, -50.0, 20.0, -80.0, -10.0, -60.0]
        b1 = analyze.bootstrap_mean_ci(deltas, resamples=500, seed=12345)
        b2 = analyze.bootstrap_mean_ci(deltas, resamples=500, seed=12345)
        self.assertEqual(b1, b2)
        self.assertLessEqual(b1["ci95"][0], b1["mean"])
        self.assertLessEqual(b1["mean"], b1["ci95"][1])

    def test_committed_4b_trace_strict_and_allow_partial(self) -> None:
        trace_4b = S2_DIR / "traces_4b_kv.jsonl"

        # Default CLI fails closed and names missing cells
        err_buf = io.StringIO()
        with redirect_stderr(err_buf):
            rc = analyze.main([str(trace_4b)])
        self.assertNotEqual(rc, 0)
        self.assertIn("feature-01", err_buf.getvalue())
        self.assertIn("retrieve-01", err_buf.getvalue())

        # --allow-partial --json succeeds and matches 4-task intersection metrics
        out_buf = io.StringIO()
        with redirect_stdout(out_buf):
            rc = analyze.main(["--allow-partial", "--json", str(trace_4b)])
        self.assertEqual(rc, 0)
        data = json.loads(out_buf.getvalue())
        m = data["models"]["4b"]
        self.assertTrue(m["partial"])
        self.assertEqual(len(m["common_cells"]), 4)
        self.assertEqual(m["missing_by_harness"]["minimal"], [["feature-01", 0]])
        self.assertEqual(m["missing_by_harness"]["loop"], [["retrieve-01", 0]])

        hs_pi = m["harness_summaries"]["pi"]
        hs_min = m["harness_summaries"]["minimal"]
        hs_loop = m["harness_summaries"]["loop"]
        self.assertAlmostEqual(hs_pi["tokens_per_pass"], 8505.0, places=1)
        self.assertAlmostEqual(hs_pi["wall_s_total"], 163.4, places=1)
        self.assertAlmostEqual(hs_min["tokens_per_pass"], 3871.0, places=1)
        self.assertAlmostEqual(hs_min["wall_s_total"], 103.5, places=1)
        self.assertAlmostEqual(hs_loop["tokens_per_pass"], 32709.0, places=1)
        self.assertAlmostEqual(hs_loop["wall_s_total"], 334.8, places=1)
        self.assertEqual(hs_pi["pass_rate_status"], "inconclusive (small n)")

    def test_committed_1_7b_cold_trace_allow_partial(self) -> None:
        trace_17b = S2_DIR / "traces_1.7b_cold.jsonl"

        # Default CLI fails closed
        err_buf = io.StringIO()
        with redirect_stderr(err_buf):
            rc = analyze.main([str(trace_17b)])
        self.assertNotEqual(rc, 0)

        # --allow-partial succeeds with empty 4-harness intersection and valid pairwise counts
        out_buf = io.StringIO()
        with redirect_stdout(out_buf):
            rc = analyze.main(["--allow-partial", "--json", str(trace_17b)])
        self.assertEqual(rc, 0)
        data = json.loads(out_buf.getvalue())
        m = data["models"]["1.7b"]
        self.assertTrue(m["partial"])
        self.assertEqual(m["common_cells"], [])
        for h in m["harnesses"]:
            self.assertEqual(m["harness_summaries"][h]["tokens_per_pass_status"], "n/a")
            self.assertIsNone(m["harness_summaries"][h]["wall_s_total"])
        pairs = {(pw["harness_a"], pw["harness_b"]): pw["matched_n"] for pw in m["pairwise"]}
        self.assertEqual(pairs[("minimal", "opencode")], 1)
        self.assertEqual(pairs[("minimal", "pi")], 1)
        self.assertEqual(pairs[("opencode", "pi")], 1)
        self.assertEqual(pairs[("loop", "opencode")], 1)


if __name__ == "__main__":
    unittest.main()
