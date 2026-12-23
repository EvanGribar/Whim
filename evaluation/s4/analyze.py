"""Summarize Stage 4 results: correctness, clean termination, verification
accuracy, recovery, and cost, per harness, with uncertainty.

Usage: analyze.py results/*.jsonl [--by-category] [--exclude-infra]
"""
from __future__ import annotations

import argparse
import json
import math
import statistics as st
from collections import defaultdict
from pathlib import Path


def wilson(k: int, n: int, z: float = 1.96) -> tuple[float, float]:
    if n == 0:
        return (0.0, 0.0)
    p = k / n
    d = 1 + z * z / n
    c = (p + z * z / (2 * n)) / d
    h = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / d
    return (max(0.0, c - h), min(1.0, c + h))


def mcnemar_exact(b: int, c: int) -> float:
    """Two-sided exact McNemar p-value for b vs c discordant pairs."""
    n = b + c
    if n == 0:
        return 1.0
    k = min(b, c)
    tail = sum(math.comb(n, i) for i in range(k + 1)) / 2 ** n
    return min(1.0, 2 * tail)


def med(xs):
    xs = [x for x in xs if x is not None]
    return st.median(xs) if xs else None


def fmt(x, nd=0):
    if x is None:
        return "-"
    return f"{x:,.{nd}f}"


def summarize(rows: list[dict]) -> list[str]:
    out = []
    by_h: dict[str, list[dict]] = defaultdict(list)
    for r in rows:
        by_h[r["harness"]].append(r)
    hs = sorted(by_h)
    out.append("| | " + " | ".join(hs) + " |")
    out.append("|---|" + "---:|" * len(hs))

    def line(label, fn):
        out.append(f"| {label} | " + " | ".join(fn(by_h[h]) for h in hs) + " |")

    def passrate(R):
        k, n = sum(r["passed"] for r in R), len(R)
        lo, hi = wilson(k, n)
        return f"{k}/{n} ({100*k/n:.0f}%, CI {100*lo:.0f}-{100*hi:.0f})" if n else "-"

    line("Correct (hidden grader)", passrate)
    line("Terminated cleanly", lambda R: f"{sum(r['terminated_cleanly'] for r in R)}/{len(R)}")
    line("Clean but wrong", lambda R: str(sum(r["terminated_cleanly"] and not r["passed"] for r in R)))
    line("Timeout / call cap", lambda R: f"{sum(r['run_status'] == 'timeout' for r in R)} / {sum(bool(r['turn_limit_hit']) for r in R)}")
    line("Median wall s", lambda R: fmt(med([r["wall_ms"] / 1000 for r in R])))
    line("Total wall min", lambda R: fmt(sum(r["wall_ms"] for r in R) / 60000))
    line("Median model calls", lambda R: fmt(med([r["turns_count"] for r in R]), 1))
    line("Total tokens (prompt+output)", lambda R: fmt(sum((r["input_tokens_total"] or 0) + (r["output_tokens_total"] or 0) for r in R)))
    def per_pass(R):
        k = sum(r["passed"] for r in R)
        t = sum((r["input_tokens_total"] or 0) + (r["output_tokens_total"] or 0) for r in R)
        return fmt(t / k) if k else "undef"
    line("Tokens per correct attempt", per_pass)
    line("Prompt tokens evaluated by server", lambda R: fmt(sum(r["prompt_eval_tokens_total"] or 0 for r in R)))
    line("Output tokens", lambda R: fmt(sum(r["output_tokens_total"] or 0 for r in R)))
    line("Agent CPU s, median / total", lambda R: f"{fmt(med([r.get('harness_cpu_s') for r in R]), 2)} / {fmt(sum(r.get('harness_cpu_s') or 0 for r in R), 1)}")
    line("Agent peak RSS MiB, median", lambda R: fmt(med([(r["harness_peak_rss_kb"] or 0) / 1024 for r in R])))
    line("Cut-off tool calls (attempts with any)", lambda R: f"{sum(r['cutoff_tool_calls'] for r in R)} ({sum(r['cutoff_tool_calls'] > 0 for r in R)})")
    line("Server 5xx (attempts with any)", lambda R: f"{sum(r['server_errors'] for r in R)} ({sum(r['server_errors'] > 0 for r in R)})")
    def rec(R):
        P = [r for r in R if r["cutoff_tool_calls"] or r["server_errors"]]
        if not P:
            return "-"
        return f"kept going {sum(bool(r['recovered_after_problem']) for r in P)}/{len(P)}, correct {sum(r['passed'] for r in P)}/{len(P)}"
    line("After a cut-off or 5xx", rec)
    out.append("")
    # Whim verification label vs grade
    W = by_h.get("whim", [])
    if W:
        out.append("Whim verification label vs hidden grade:")
        tab = defaultdict(lambda: [0, 0])
        for r in W:
            tab[r.get("whim_verification") or "(none)"][0 if r["passed"] else 1] += 1
        for k, (p, f) in sorted(tab.items()):
            out.append(f"- {k}: {p} correct, {f} wrong")
        out.append("")
    # paired comparisons against whim
    if "whim" in by_h:
        idx = {(r["harness"], r["task_id"], r["repeat"]): r["passed"] for r in rows}
        for h in hs:
            if h == "whim":
                continue
            keys = [(t, rep) for (hh, t, rep) in idx if hh == "whim" and (h, t, rep) in idx]
            both = sum(idx[("whim", t, rep)] and idx[(h, t, rep)] for t, rep in keys)
            ow = sum(idx[("whim", t, rep)] and not idx[(h, t, rep)] for t, rep in keys)
            oh = sum(idx[(h, t, rep)] and not idx[("whim", t, rep)] for t, rep in keys)
            nei = len(keys) - both - ow - oh
            out.append(f"Paired whim vs {h} ({len(keys)} pairs): both {both}, only whim {ow}, only {h} {oh}, neither {nei}; exact McNemar p = {mcnemar_exact(ow, oh):.3f}")
        out.append("")
    return out


def main() -> None:
    p = argparse.ArgumentParser()
    p.add_argument("files", nargs="+")
    p.add_argument("--by-category", action="store_true")
    p.add_argument("--by-task", action="store_true")
    a = p.parse_args()
    rows = [json.loads(l) for f in a.files for l in Path(f).read_text(encoding="utf8").splitlines() if l.strip()]
    excluded = [r for r in rows if r.get("infra_failure")]
    rows = [r for r in rows if not r.get("infra_failure")]
    groups = defaultdict(list)
    for r in rows:
        groups[(r["set"], r["model_key"], r["max_tokens"])].append(r)
    for (s, m, mt), R in sorted(groups.items()):
        print(f"## set={s} model={m} max_tokens={mt}\n")
        print("\n".join(summarize(R)))
        if a.by_task or a.by_category:
            key = "task_id" if a.by_task else "category"
            hs = sorted({r["harness"] for r in R})
            print(f"| {key} | " + " | ".join(hs) + " |")
            print("|---|" + "---:|" * len(hs))
            for k in sorted({r[key] for r in R}):
                cells = []
                for h in hs:
                    X = [r for r in R if r[key] == k and r["harness"] == h]
                    cells.append(f"{sum(r['passed'] for r in X)}/{len(X)}")
                print(f"| {k} | " + " | ".join(cells) + " |")
            print()
    if excluded:
        print(f"Excluded as infrastructure failures: {len(excluded)}")
        for r in excluded:
            print(f"- {r['harness']} {r['task_id']} r{r['repeat']}: {', '.join(r['infra_failure'])}")


if __name__ == "__main__":
    main()
