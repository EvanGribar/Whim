"""Summarize complete pilot matrices without dropping failures."""
from collections import Counter
import json
from pathlib import Path
from statistics import mean, stdev
import sys

from pilot import LOCK, TASKS


def report(rows):
    expected = {(f"Qwen3-{size}B-Q4_K_M", task, rep)
                for size in LOCK["models"] for task in TASKS for rep in range(2)}
    actual = {(r["model"]["id"], r["task_id"], r["repeat"]) for r in rows}
    if actual != expected or len(rows) != len(expected):
        raise ValueError("missing or duplicate pilot attempts")
    for field in ("task_revision", "harness", "runtime", "flags", "policy", "environment"):
        if any(r[field] != rows[0][field] for r in rows):
            raise ValueError("mixed " + field)
    for model in sorted({key[0] for key in expected}):
        group = [r for r in rows if r["model"]["id"] == model]
        outcomes = Counter(r["verdict"] for r in group)
        seconds = [r["timing"]["wall_ms"]/1000 for r in group]
        repeats = [sum(r["timing"]["wall_ms"] for r in group if r["repeat"] == i)/1000
                   for i in range(2)]
        tokens = [sum(t["input"]+t["output"] for t in r["turns"]) for r in group]
        successes = outcomes["pass"]
        print(model, dict(outcomes))
        print("seconds by repeat", repeats, "sample sd", stdev(repeats))
        print("observed tokens", sum(tokens), "mean", mean(tokens), "seconds", sum(seconds))
        print("seconds per success", sum(seconds)/successes if successes else None)
        print("repeated reads", sum(e["repeated"] for r in group for e in r["events"]))
        for task in TASKS:
            print(task, [(r["verdict"], n) for r, n in zip(group, tokens) if r["task_id"] == task])


if __name__ == "__main__":
    report([json.loads(line) for line in Path(sys.argv[1]).read_text().splitlines()])
