"""Summarize a Stage 3 results file: pass rates, cost, and Whim's verification labels.

usage: python3 analyze.py results.jsonl [more.jsonl ...]
"""
from __future__ import annotations

import json
import statistics
import sys
from collections import defaultdict


def load(paths: list[str]) -> list[dict]:
    rows = []
    for p in paths:
        with open(p, encoding="utf8") as f:
            rows += [json.loads(line) for line in f if line.strip()]
    return rows


def med(xs: list[float]) -> float:
    return statistics.median(xs) if xs else float("nan")


def main() -> None:
    rows = load(sys.argv[1:])
    by_h: dict[str, list[dict]] = defaultdict(list)
    for r in rows:
        by_h[r["harness"]].append(r)

    print("## Per agent\n")
    print("| Agent | Attempts | Passed | Tasks passed at least once | Median wall s | Median output tok | Median prompt tok evaluated | Median model calls | Peak RSS MiB (median) |")
    print("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
    for h, rs in sorted(by_h.items()):
        passed = sum(r["passed"] for r in rs)
        tasks = {r["task_id"] for r in rs}
        any_pass = {r["task_id"] for r in rs if r["passed"]}
        rss = [r["harness_peak_rss_kb"] / 1024 for r in rs if r.get("harness_peak_rss_kb")]
        print(
            f"| {h} | {len(rs)} | {passed} ({passed / len(rs):.0%}) | {len(any_pass)}/{len(tasks)} "
            f"| {med([r['wall_ms'] / 1000 for r in rs]):.0f} "
            f"| {med([r['output_tokens_total'] or 0 for r in rs]):.0f} "
            f"| {med([r['prompt_eval_tokens_total'] or 0 for r in rs]):.0f} "
            f"| {med([r['turns_count'] for r in rs]):.0f} "
            f"| {med(rss):.0f} |"
        )

    print("\n## Per task (passes / attempts)\n")
    harnesses = sorted(by_h)
    print("| Task | Category | " + " | ".join(harnesses) + " |")
    print("|---|---|" + "---:|" * len(harnesses))
    tasks = sorted({(r["task_id"], r["category"]) for r in rows})
    for t, cat in tasks:
        cells = []
        for h in harnesses:
            rs = [r for r in by_h[h] if r["task_id"] == t]
            cells.append(f"{sum(r['passed'] for r in rs)}/{len(rs)}")
        print(f"| {t} | {cat} | " + " | ".join(cells) + " |")

    print("\n## Paired comparison (same task, same attempt index)\n")
    if len(harnesses) == 2:
        a, b = harnesses
        idx = {(r["harness"], r["task_id"], r["repeat"]): r for r in rows}
        both = only_a = only_b = neither = 0
        wall_ratio = []
        for (h, t, rep), r in idx.items():
            if h != a or (b, t, rep) not in idx:
                continue
            o = idx[(b, t, rep)]
            both += r["passed"] and o["passed"]
            only_a += r["passed"] and not o["passed"]
            only_b += o["passed"] and not r["passed"]
            neither += not r["passed"] and not o["passed"]
            wall_ratio.append(o["wall_ms"] / max(r["wall_ms"], 1))
        print(f"- pairs: {both + only_a + only_b + neither}; both pass {both}, only {a} {only_a}, only {b} {only_b}, neither {neither}")
        print(f"- median wall-time ratio {b}/{a}: {med(wall_ratio):.2f}")

    print("\n## Failure verdicts\n")
    for h in harnesses:
        counts: dict[str, int] = defaultdict(int)
        for r in by_h[h]:
            if not r["passed"]:
                counts[r["verdict"]] += 1
        print(f"- {h}: " + (", ".join(f"{k} {v}" for k, v in sorted(counts.items())) or "none"))

    wr = by_h.get("whim", [])
    if wr:
        print("\n## Whim verification label vs. independent grade\n")
        print("| Label | Attempts | Graded pass | Graded fail |")
        print("|---|---:|---:|---:|")
        labels: dict[str, list[bool]] = defaultdict(list)
        for r in wr:
            labels[r.get("whim_verification") or "none"].append(r["passed"])
        for lab, ps in sorted(labels.items()):
            print(f"| {lab} | {len(ps)} | {sum(ps)} | {len(ps) - sum(ps)} |")
        st: dict[str, int] = defaultdict(int)
        for r in wr:
            st[r.get("whim_status") or "none"] += 1
        print("\nWhim run statuses: " + ", ".join(f"{k} {v}" for k, v in sorted(st.items())))


if __name__ == "__main__":
    main()
