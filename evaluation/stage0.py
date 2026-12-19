"""Offline instrumentation exercise. No model, subprocess or real filesystem tools."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import platform
import sys
from time import perf_counter_ns
import uuid

ROOT = Path(__file__).resolve().parent


def digest(value):
    return hashlib.sha256(value).hexdigest()


def fixtures():
    tasks = json.loads((ROOT / "fixtures.json").read_text(encoding="utf8"))
    if len({task["id"] for task in tasks}) != len(tasks):
        raise ValueError("duplicate task id")
    return tasks


def operate(files, writable, action):
    op, *args = action
    if op == "list":
        return "ok", sorted(files)
    if op == "answer":
        return "ok", args[0]
    if op not in ("read", "write"):
        return "denied", None
    key = args[0]
    if any(part in ("", ".", "..") for part in key.split("/")) or any(
        c in key for c in (chr(92), ":")
    ):
        return "denied", None
    if key not in files:
        return "missing", None
    if op == "read":
        return "ok", files[key]
    if key not in writable:
        return "denied", None
    files[key] = args[1]
    return "ok", None


def verify(task, files, answer, events):
    errors = [e["status"] for e in events if e["status"] != "ok"]
    return (files == task.get("expected", task["files"])
            and answer == task.get("answer")
            and errors == task.get("errors", []))


def metrics(events):
    reads = set()
    repeated = 0
    for e in events:
        if e["op"] == "read" and e["status"] == "ok":
            repeated += e["target"] in reads
            reads.add(e["target"])
        if e["op"] == "write" and e["status"] == "ok":
            reads.discard(e["target"])
    return dict(calls=len(events), failures=sum(e["status"] != "ok" for e in events),
                denied=sum(e["status"] == "denied" for e in events),
                repeated_reads=repeated)


def run(task, revision):
    start = perf_counter_ns()
    files = task["files"].copy()
    writable = task.get("writable", [])
    events = []
    answer = None
    for action in task["steps"]:
        before = perf_counter_ns()
        status, result = operate(files, writable, action)
        elapsed = perf_counter_ns() - before
        op = action[0]
        if op == "answer":
            answer = result
        # Keep arguments, responses and file contents out of exported traces.
        target = sorted(files).index(action[1]) if (
            op in ("read", "write") and status == "ok") else None
        events.append(dict(op=op, status=status, target=target, duration_ns=elapsed))
    passed = verify(task, files, answer, events)
    wall = perf_counter_ns() - start
    return dict(
        schema_version=1, run_id=uuid.uuid4().hex, task_id=task["id"],
        task_revision=digest(json.dumps(task, sort_keys=True).encode()),
        harness=dict(name="synthetic", version=revision, commit=None),
        model=None, environment=dict(os=platform.platform(), cpu=platform.processor(),
                                     ram_bytes=None, offline=True, python=platform.python_version()),
        policy=dict(network="blocked", writable=writable, max_turns=len(task["steps"]),
                    timeout_seconds=None),
        usage=dict(input_tokens=None, output_tokens=None, cache_read_tokens=None,
                   cache_write_tokens=None, source="not-applicable"),
        timing=dict(wall_ms=wall / 1e6, model_ms=None,
                    tool_ms=sum(e["duration_ns"] for e in events) / 1e6),
        tools=metrics(events), events=events,
        verdict=dict(status="pass" if passed else "fail", verifier=revision),
        artifact_paths=[], trace_file=None)


def replay(path):
    counts = Counter()
    totals = Counter()
    seen = set()
    with path.open(encoding="utf8") as stream:
        for line in stream:
            record = json.loads(line)
            events = record["events"]
            status = record["verdict"]["status"]
            if (record["schema_version"] != 1 or record["harness"]["name"] != "synthetic"
                    or status not in ("pass", "fail") or record["run_id"] in seen
                    or metrics(events) != record["tools"]
                    or sum(e["duration_ns"] for e in events) / 1e6 != record["timing"]["tool_ms"]):
                raise ValueError("inconsistent or unsupported trace")
            seen.add(record["run_id"])
            counts[status] += 1
            totals.update(record["tools"])
    if not seen:
        raise ValueError("empty trace")
    return dict(attempts=len(seen), passed=counts["pass"], failed=counts["fail"], **totals)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["run", "replay"])
    parser.add_argument("path", type=Path)
    args = parser.parse_args()
    if args.mode == "run":
        revision = digest(Path(__file__).read_bytes())
        records = [run(task, revision) for task in fixtures()]
        with args.path.open("x", encoding="utf8") as stream:
            for record in records:
                print(json.dumps(record), file=stream)
    summary = replay(args.path)
    print(json.dumps(summary))
    return int(summary["failed"] > 0)


if __name__ == "__main__":
    sys.exit(main())
