"""Analyze Stage 2 JSONL traces into comparable harness x model scorecards."""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import random
import sys
from collections import Counter, defaultdict
from pathlib import Path
from statistics import mean, median, stdev
from typing import Any

WILSON_Z_95 = 1.959963984540054
MIN_POWER_N = 10
METADATA_FIELDS = ("task_revision", "model_sha256", "cache_prompt")


def wilson_interval(passes: int, total: int, z: float = WILSON_Z_95) -> tuple[float, float] | None:
    """Return 95% Wilson score interval (low, high) for passes / total."""
    if total <= 0:
        return None
    p = passes / total
    z2 = z * z
    denom = 1.0 + z2 / total
    center = (p + z2 / (2.0 * total)) / denom
    half = (z * math.sqrt((p * (1.0 - p) + z2 / (4.0 * total)) / total)) / denom
    return max(0.0, center - half), min(1.0, center + half)


def dispersion(values: list[float]) -> dict[str, float | int | None]:
    """Return count, mean, median, and sample stdev (when n >= 2)."""
    n = len(values)
    if n == 0:
        return {"n": 0, "mean": None, "median": None, "stdev": None}
    return {
        "n": n,
        "mean": mean(values),
        "median": median(values),
        "stdev": stdev(values) if n >= 2 else None,
    }


def mcnemar_exact_p(a_pass_b_fail: int, a_fail_b_pass: int) -> float:
    """Exact two-sided McNemar sign-test p-value for discordant paired counts."""
    n_disc = a_pass_b_fail + a_fail_b_pass
    if n_disc == 0:
        return 1.0
    k = min(a_pass_b_fail, a_fail_b_pass)
    tail_sum = sum(math.comb(n_disc, i) for i in range(k + 1))
    return min(1.0, math.ldexp(2.0 * tail_sum, -n_disc))


def _deterministic_seed(label: str, base_seed: int) -> int:
    digest = hashlib.sha256(f"{base_seed}:{label}".encode("utf8")).digest()
    return int.from_bytes(digest[:8], "big")


def bootstrap_mean_ci(
    deltas: list[float],
    *,
    resamples: int = 2000,
    seed: int = 0,
) -> dict[str, Any] | None:
    """Deterministic percentile bootstrap 95% CI for the mean of paired deltas."""
    n = len(deltas)
    if n == 0:
        return None
    obs_mean = mean(deltas)
    obs_median = median(deltas)
    if n == 1:
        return {
            "n": 1,
            "mean": obs_mean,
            "median": obs_median,
            "ci95": [deltas[0], deltas[0]],
        }
    rng = random.Random(seed)
    boot_means = sorted(sum(rng.choices(deltas, k=n)) / n for _ in range(resamples))
    lo_idx = int(0.025 * (resamples - 1))
    hi_idx = int(0.975 * (resamples - 1))
    return {
        "n": n,
        "mean": obs_mean,
        "median": obs_median,
        "ci95": [boot_means[lo_idx], boot_means[hi_idx]],
    }


def _format_cell(cell: tuple[str, int]) -> str:
    return f"{cell[0]} (r{cell[1]})"


def _summarize_harness(
    eval_rows: list[dict[str, Any]],
    observed_rows: list[dict[str, Any]],
) -> dict[str, Any]:
    n = len(eval_rows)
    observed_n = len(observed_rows)
    passes = sum(1 for r in eval_rows if r["passed"])
    pass_rate = (passes / n) if n else None
    ci = wilson_interval(passes, n)
    pass_status = "n/a" if n == 0 else ("inconclusive (small n)" if n < MIN_POWER_N else "ok")

    toks = [float(r["total_tokens"]) for r in eval_rows if r.get("total_tokens") is not None]
    wall_s_vals = [float(r["wall_ms"]) / 1000.0 for r in eval_rows]

    tok_tot = int(sum(toks)) if n > 0 and toks else (0 if n > 0 else None)
    if n == 0:
        tok_per_pass: float | None = None
        tok_per_pass_status = "n/a"
        wall_s_tot: float | None = None
        wall_s_per_pass: float | None = None
        wall_s_per_pass_status = "n/a"
    else:
        wall_s_tot = sum(wall_s_vals)
        if passes > 0:
            tok_per_pass = (tok_tot / passes) if tok_tot is not None else None
            tok_per_pass_status = "ok" if tok_per_pass is not None else "n/a"
            wall_s_per_pass = wall_s_tot / passes
            wall_s_per_pass_status = "ok"
        else:
            tok_per_pass = None
            tok_per_pass_status = "undef"
            wall_s_per_pass = None
            wall_s_per_pass_status = "undef"

    first_agent_ins: list[float] = []
    agent_grows: list[float] = []
    aux_calls = 0
    aux_tokens = 0
    for r in eval_rows:
        agent_in = [
            t["input_tokens"]
            for t in r.get("turns", [])
            if t.get("tool_count", 0) > 0 and t.get("input_tokens") is not None
        ]
        aux_turns = [t for t in r.get("turns", []) if t.get("tool_count", 0) == 0]
        aux_calls += len(aux_turns)
        aux_tokens += sum((t.get("input_tokens") or 0) + (t.get("output_tokens") or 0) for t in aux_turns)
        if agent_in:
            first_agent_ins.append(float(agent_in[0]))
            agent_grows.append(float(max(agent_in) - min(agent_in)) if len(agent_in) >= 2 else 0.0)

    rss_vals = [r["harness_peak_rss_kb"] for r in observed_rows if r.get("harness_peak_rss_kb") is not None]
    cn_vals = [r["cache_n_total"] for r in observed_rows if r.get("cache_n_total") is not None]

    return {
        "n": n,
        "observed_n": observed_n,
        "passes": passes,
        "pass_rate": pass_rate,
        "pass_rate_ci95": list(ci) if ci is not None else None,
        "pass_rate_status": pass_status,
        "tokens_total": tok_tot,
        "tokens_per_pass": tok_per_pass,
        "tokens_per_pass_status": tok_per_pass_status,
        "wall_s_total": wall_s_tot,
        "wall_s_per_pass": wall_s_per_pass,
        "wall_s_per_pass_status": wall_s_per_pass_status,
        "tokens_dispersion": dispersion(toks),
        "wall_s_dispersion": dispersion(wall_s_vals),
        "first_turn_in_avg": mean(first_agent_ins) if first_agent_ins else None,
        "grow_avg": mean(agent_grows) if agent_grows else None,
        "turns_avg": mean(r["turns_count"] for r in eval_rows) if eval_rows else None,
        "tool_calls": sum(r["tools"]["total_calls"] for r in eval_rows) if eval_rows else 0,
        "repeated_reads": sum(r["tools"]["repeated_reads"] for r in eval_rows) if eval_rows else 0,
        "rss_mib_max": (max(rss_vals) / 1024.0) if rss_vals else None,
        "failures": dict(Counter(r["verdict"] for r in eval_rows if not r["passed"])),
        "aux_calls": aux_calls,
        "aux_tokens": aux_tokens,
        "cache_n_observed": len(cn_vals),
        "cache_n_sum": sum(cn_vals) if cn_vals else None,
    }


def analyze(
    rows: list[dict[str, Any]],
    *,
    allow_partial: bool = False,
    bootstrap_resamples: int = 2000,
    bootstrap_seed: int = 0,
) -> dict[str, Any]:
    """Validate Stage 2 trace rows and compute structured scorecard and paired statistics."""
    if not rows:
        raise ValueError("no trace rows provided")

    by_model: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for r in rows:
        by_model[r["model_key"]].append(r)

    models_out: dict[str, Any] = {}
    for mk in sorted(by_model):
        mrows = by_model[mk]

        # 1. Always reject duplicate (harness, task_id, repeat) rows
        seen_keys: dict[tuple[str, str, int], int] = Counter(
            (r["harness"], r["task_id"], r["repeat"]) for r in mrows
        )
        duplicates = sorted(k for k, cnt in seen_keys.items() if cnt > 1)
        if duplicates:
            dup_str = ", ".join(f"{h}/{t} (r{rep})" for h, t, rep in duplicates)
            raise ValueError(f"model {mk}: duplicate cell(s): {dup_str}")

        # 2. Always reject mixed metadata within a model_key
        metadata: dict[str, Any] = {}
        for field in METADATA_FIELDS:
            vals = {r.get(field) for r in mrows}
            if len(vals) > 1:
                raise ValueError(f"model {mk}: mixed {field}: {sorted(vals, key=repr)}")
            metadata[field] = next(iter(vals))

        # 3. Completeness check across harnesses for this model_key
        harnesses = sorted({r["harness"] for r in mrows})
        all_cells = sorted({(r["task_id"], r["repeat"]) for r in mrows})
        all_cells_set = set(all_cells)
        rows_by_harness_cell: dict[str, dict[tuple[str, int], dict[str, Any]]] = {
            h: {} for h in harnesses
        }
        for r in mrows:
            rows_by_harness_cell[r["harness"]][(r["task_id"], r["repeat"])] = r

        missing_by_harness: dict[str, list[tuple[str, int]]] = {}
        for h in harnesses:
            missing = sorted(all_cells_set - set(rows_by_harness_cell[h]))
            if missing:
                missing_by_harness[h] = missing

        if missing_by_harness and not allow_partial:
            details = "; ".join(
                f"{h}=[{', '.join(_format_cell(c) for c in cells)}]"
                for h, cells in sorted(missing_by_harness.items())
            )
            raise ValueError(
                f"model {mk}: incomplete matrix (pass --allow-partial to analyze common intersection); "
                f"missing cells: {details}"
            )

        is_partial = bool(missing_by_harness)
        common_cells = sorted(
            set.intersection(*(set(rows_by_harness_cell[h]) for h in harnesses))
        ) if harnesses else []
        eval_cells = common_cells if is_partial else all_cells

        harness_summaries: dict[str, Any] = {}
        for h in harnesses:
            observed_rows = [rows_by_harness_cell[h][c] for c in sorted(rows_by_harness_cell[h])]
            eval_rows = [rows_by_harness_cell[h][c] for c in eval_cells if c in rows_by_harness_cell[h]]
            harness_summaries[h] = _summarize_harness(eval_rows, observed_rows)

        # 4. Pairwise matched comparisons on each pair's shared (task_id, repeat) cells
        pairwise: list[dict[str, Any]] = []
        for idx, h_a in enumerate(harnesses):
            for h_b in harnesses[idx + 1 :]:
                matched = sorted(set(rows_by_harness_cell[h_a]) & set(rows_by_harness_cell[h_b]))
                if not matched:
                    continue
                both_pass = 0
                both_fail = 0
                a_pass_b_fail = 0
                a_fail_b_pass = 0
                token_deltas: list[float] = []
                wall_s_deltas: list[float] = []
                for cell in matched:
                    ra = rows_by_harness_cell[h_a][cell]
                    rb = rows_by_harness_cell[h_b][cell]
                    pa = bool(ra["passed"])
                    pb = bool(rb["passed"])
                    if pa and pb:
                        both_pass += 1
                    elif not pa and not pb:
                        both_fail += 1
                    elif pa and not pb:
                        a_pass_b_fail += 1
                    else:
                        a_fail_b_pass += 1
                    if ra.get("total_tokens") is not None and rb.get("total_tokens") is not None:
                        token_deltas.append(float(ra["total_tokens"] - rb["total_tokens"]))
                    wall_s_deltas.append((float(ra["wall_ms"]) - float(rb["wall_ms"])) / 1000.0)

                n_matched = len(matched)
                pairwise.append(
                    {
                        "harness_a": h_a,
                        "harness_b": h_b,
                        "matched_n": n_matched,
                        "matched_cells": [[t, rep] for t, rep in matched],
                        "both_pass": both_pass,
                        "both_fail": both_fail,
                        "a_pass_b_fail": a_pass_b_fail,
                        "a_fail_b_pass": a_fail_b_pass,
                        "mcnemar_p": mcnemar_exact_p(a_pass_b_fail, a_fail_b_pass),
                        "token_delta_a_minus_b": bootstrap_mean_ci(
                            token_deltas,
                            resamples=bootstrap_resamples,
                            seed=_deterministic_seed(f"{mk}:{h_a}:{h_b}:tokens", bootstrap_seed),
                        ),
                        "wall_s_delta_a_minus_b": bootstrap_mean_ci(
                            wall_s_deltas,
                            resamples=bootstrap_resamples,
                            seed=_deterministic_seed(f"{mk}:{h_a}:{h_b}:wall_s", bootstrap_seed),
                        ),
                        "status": "inconclusive (small n)" if n_matched < MIN_POWER_N else "ok",
                    }
                )

        # 5. Per-category pass counts on evaluated cells
        cats = sorted({r["category"] for r in mrows})
        per_category: dict[str, dict[str, dict[str, int]]] = {}
        for h in harnesses:
            eval_rows = [rows_by_harness_cell[h][c] for c in eval_cells if c in rows_by_harness_cell[h]]
            per_category[h] = {}
            for c in cats:
                cg = [r for r in eval_rows if r["category"] == c]
                per_category[h][c] = {
                    "passed": sum(1 for r in cg if r["passed"]),
                    "total": len(cg),
                }

        models_out[mk] = {
            "model_key": mk,
            "total_rows": len(mrows),
            "partial": is_partial,
            "metadata": metadata,
            "harnesses": harnesses,
            "all_cells": [[t, rep] for t, rep in all_cells],
            "common_cells": [[t, rep] for t, rep in common_cells],
            "missing_by_harness": {
                h: [[t, rep] for t, rep in cells]
                for h, cells in sorted(missing_by_harness.items())
            },
            "harness_summaries": harness_summaries,
            "pairwise": pairwise,
            "per_category": per_category,
        }

    return {
        "total_attempts": len(rows),
        "allow_partial": allow_partial,
        "min_power_n": MIN_POWER_N,
        "models": models_out,
    }


def _fmt_ratio(val: float | None, status: str, fmt: str) -> str:
    if status == "n/a":
        return "n/a"
    if status == "undef" or val is None:
        return "undef"
    return format(val, fmt)


def _fmt_disp(disp: dict[str, Any], fmt: str) -> str:
    if disp["n"] == 0:
        return "n/a"
    sd = format(disp["stdev"], fmt) if disp["stdev"] is not None else "n/a"
    return f"mean={format(disp['mean'], fmt)} median={format(disp['median'], fmt)} sd={sd}"


def format_report(result: dict[str, Any]) -> str:
    lines: list[str] = [f"Total attempts: {result['total_attempts']}"]
    for mk, mdata in result["models"].items():
        status_tag = "PARTIAL (common intersection only)" if mdata["partial"] else "COMPLETE"
        lines.append(
            f"\n=== Model: {mk} [{status_tag}] "
            f"(common cells: {len(mdata['common_cells'])}/{len(mdata['all_cells'])}) ==="
        )
        if mdata["missing_by_harness"]:
            lines.append("Missing cells per harness:")
            for h, cells in mdata["missing_by_harness"].items():
                formatted = ", ".join(f"{t} (r{rep})" for t, rep in cells)
                lines.append(f"  {h:9s}: {formatted}")
        if mdata["partial"] and not mdata["common_cells"]:
            lines.append("Common all-harness intersection is empty; comparative ratios are n/a.")

        header = (
            f"{'Model':6s} {'Harness':9s} {'Pass':7s} {'95% Wilson CI':18s} {'TokTot':8s} {'Tok/Pass':9s} "
            f"{'1stIn':6s} {'GrowAvg':7s} {'Turns':5s} {'Calls':5s} {'RepRd':5s} "
            f"{'Wall/s':7s} {'RSS_MiB':7s} {'Failures'}"
        )
        lines.append(header)
        lines.append("-" * len(header))

        for h in mdata["harnesses"]:
            hs = mdata["harness_summaries"][h]
            n = hs["n"]
            passes = hs["passes"]
            pass_str = f"{passes:2d}/{n:<4d}" if n > 0 else "n/a    "
            if hs["pass_rate_ci95"] is not None:
                lo, hi = hs["pass_rate_ci95"]
                ci_str = f"[{lo*100:5.1f}%, {hi*100:5.1f}%]"
            else:
                ci_str = "n/a"
            tok_tot_str = f"{hs['tokens_total']:8d}" if hs["tokens_total"] is not None else f"{'n/a':>8s}"
            tok_per_pass_str = _fmt_ratio(hs["tokens_per_pass"], hs["tokens_per_pass_status"], ".0f")
            first_in = f"{hs['first_turn_in_avg']:.0f}" if hs["first_turn_in_avg"] is not None else "n/a"
            grow_avg = f"{hs['grow_avg']:.0f}" if hs["grow_avg"] is not None else "n/a"
            turns_str = f"{hs['turns_avg']:5.2f}" if hs["turns_avg"] is not None else f"{'n/a':>5s}"
            wall_str = f"{hs['wall_s_total']:7.1f}" if hs["wall_s_total"] is not None else f"{'n/a':>7s}"
            rss_str = f"{hs['rss_mib_max']:.1f}" if hs["rss_mib_max"] is not None else "n/a"
            note = f" [{hs['pass_rate_status']}]" if hs["pass_rate_status"] != "ok" else ""
            lines.append(
                f"{mk:6s} {h:9s} {pass_str:7s} {ci_str:18s} {tok_tot_str} {tok_per_pass_str:>9s} "
                f"{first_in:>6s} {grow_avg:>7s} {turns_str} {hs['tool_calls']:5d} {hs['repeated_reads']:5d} "
                f"{wall_str} {rss_str:>7s} {hs['failures']}{note}"
            )
            if hs["aux_calls"]:
                lines.append(
                    f"    (includes {hs['aux_calls']} aux/non-tool LLM calls totaling {hs['aux_tokens']} tokens)"
                )

        lines.append("\nPer-task dispersion (evaluated cells):")
        for h in mdata["harnesses"]:
            hs = mdata["harness_summaries"][h]
            lines.append(
                f"  {mk:6s} {h:9s}: tokens({_fmt_disp(hs['tokens_dispersion'], '.1f')})  "
                f"wall_s({_fmt_disp(hs['wall_s_dispersion'], '.2f')})"
            )

        lines.append("\nPairwise matched comparisons (A - B):")
        if not mdata["pairwise"]:
            lines.append("  (no harness pairs share any (task_id, repeat) cell)")
        else:
            for pw in mdata["pairwise"]:
                td = pw["token_delta_a_minus_b"]
                wd = pw["wall_s_delta_a_minus_b"]
                td_str = (
                    f"{td['mean']:+.1f} 95% CI [{td['ci95'][0]:+.1f}, {td['ci95'][1]:+.1f}]"
                    if td is not None
                    else "n/a"
                )
                wd_str = (
                    f"{wd['mean']:+.2f}s 95% CI [{wd['ci95'][0]:+.2f}s, {wd['ci95'][1]:+.2f}s]"
                    if wd is not None
                    else "n/a"
                )
                lines.append(
                    f"  {pw['harness_a']} vs {pw['harness_b']} (n={pw['matched_n']}, {pw['status']}): "
                    f"disc=({pw['a_pass_b_fail']} A-only / {pw['a_fail_b_pass']} B-only) "
                    f"McNemar p={pw['mcnemar_p']:.4f} | "
                    f"dTok={td_str} | dWall={wd_str}"
                )

        lines.append("\nPer-category pass counts (evaluated cells):")
        for h in mdata["harnesses"]:
            parts = [
                f"{c}={counts['passed']}/{counts['total']}"
                for c, counts in mdata["per_category"][h].items()
            ]
            lines.append(f"  {mk:6s} {h:9s}: " + "  ".join(parts))

        lines.append("\nCache check (timings.cache_n totals):")
        for h in mdata["harnesses"]:
            hs = mdata["harness_summaries"][h]
            lines.append(
                f"  {mk:6s} {h:9s}: observed={hs['cache_n_observed']}/{hs['observed_n']} sum={hs['cache_n_sum']}"
            )
    return "\n".join(lines)


def summarize(rows: list[dict[str, Any]], *, allow_partial: bool = False) -> dict[str, Any]:
    result = analyze(rows, allow_partial=allow_partial)
    print(format_report(result))
    return result


def load_rows(paths: list[Path]) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for p in paths:
        for line in p.read_text(encoding="utf8").splitlines():
            if line.strip():
                rows.append(json.loads(line))
    return rows


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", nargs="+", type=Path, help="Stage 2 JSONL trace file(s)")
    parser.add_argument(
        "--allow-partial",
        action="store_true",
        help="Allow missing (task_id, repeat) cells and restrict comparative metrics to the common intersection",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON analysis output",
    )
    args = parser.parse_args(argv)
    try:
        rows = load_rows(args.traces)
        result = analyze(rows, allow_partial=args.allow_partial)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(format_report(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
