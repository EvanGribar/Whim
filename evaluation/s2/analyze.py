"""Analyze Stage 2 JSONL traces into comparable harness x model scorecards."""
from __future__ import annotations

import json
import sys
from collections import Counter, defaultdict
from pathlib import Path
from statistics import mean, median


def summarize(rows: list[dict]) -> None:
    print(f"Total attempts: {len(rows)}")
    groups: dict[tuple[str, str], list[dict]] = defaultdict(list)
    for r in rows:
        groups[(r["model_key"], r["harness"])].append(r)

    header = (
        f"{'Model':6s} {'Harness':9s} {'Pass':7s} {'TokTot':8s} {'Tok/Pass':9s} "
        f"{'1stIn':6s} {'GrowAvg':7s} {'Turns':5s} {'Calls':5s} {'RepRd':5s} "
        f"{'Wall/s':7s} {'RSS_MiB':7s} {'Failures'}"
    )
    print(header)
    print("-" * len(header))

    for (mk, h), g in sorted(groups.items()):
        n = len(g)
        passes = sum(1 for r in g if r["passed"])
        toks = [r["total_tokens"] for r in g if r["total_tokens"] is not None]
        tok_tot = sum(toks) if toks else 0
        tok_per_pass = f"{tok_tot / passes:.0f}" if passes else "undef"
        first_agent_ins = []
        agent_grows = []
        aux_calls = 0
        aux_tokens = 0
        for r in g:
            agent_in = [t["input_tokens"] for t in r.get("turns", []) if t.get("tool_count", 0) > 0 and t.get("input_tokens") is not None]
            aux_turns = [t for t in r.get("turns", []) if t.get("tool_count", 0) == 0]
            aux_calls += len(aux_turns)
            aux_tokens += sum((t.get("input_tokens") or 0) + (t.get("output_tokens") or 0) for t in aux_turns)
            if agent_in:
                first_agent_ins.append(agent_in[0])
                agent_grows.append(max(agent_in) - min(agent_in) if len(agent_in) >= 2 else 0)
        first_in = f"{mean(first_agent_ins):.0f}" if first_agent_ins else "n/a"
        grow_avg = f"{mean(agent_grows):.0f}" if agent_grows else "n/a"
        turns = mean(r["turns_count"] for r in g)
        calls = sum(r["tools"]["total_calls"] for r in g)
        reprd = sum(r["tools"]["repeated_reads"] for r in g)
        wall_s = sum(r["wall_ms"] for r in g) / 1000.0
        rss_vals = [r["harness_peak_rss_kb"] for r in g if r["harness_peak_rss_kb"] is not None]
        rss_mib = f"{max(rss_vals)/1024:.1f}" if rss_vals else "n/a"
        fails = dict(Counter(r["verdict"] for r in g if not r["passed"]))
        print(
            f"{mk:6s} {h:9s} {passes:2d}/{n:<4d} {tok_tot:8d} {tok_per_pass:>9s} "
            f"{first_in:>6s} {grow_avg:>7s} {turns:5.2f} {calls:5d} {reprd:5d} "
            f"{wall_s:7.1f} {rss_mib:>7s} {fails}"
        )
        if aux_calls:
            print(f"    (includes {aux_calls} aux/non-tool LLM calls totaling {aux_tokens} tokens)")

    print("\nPer-category pass counts:")
    cats = sorted({r["category"] for r in rows})
    for (mk, h), g in sorted(groups.items()):
        parts = []
        for c in cats:
            cg = [r for r in g if r["category"] == c]
            cp = sum(1 for r in cg if r["passed"])
            parts.append(f"{c}={cp}/{len(cg)}")
        print(f"  {mk:6s} {h:9s}: " + "  ".join(parts))

    print("\nCache check (timings.cache_n totals):")
    for (mk, h), g in sorted(groups.items()):
        cn = [r["cache_n_total"] for r in g if r["cache_n_total"] is not None]
        print(f"  {mk:6s} {h:9s}: observed={len(cn)}/{len(g)} sum={sum(cn) if cn else None}")


def main() -> None:
    paths = [Path(p) for p in sys.argv[1:]]
    rows = []
    for p in paths:
        for line in p.read_text(encoding="utf8").splitlines():
            if line.strip():
                rows.append(json.loads(line))
    summarize(rows)


if __name__ == "__main__":
    main()
