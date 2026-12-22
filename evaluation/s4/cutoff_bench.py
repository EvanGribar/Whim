"""Micro-benchmark: what should an agent show the model after the output-token
limit cuts a tool call off?

Whole-task runs are too noisy to compare recovery messages, so this branches
every variant from the same real cut-off. For each scenario and seed the model
first makes its own call under a small limit; if that call is cut off, each
variant replays it differently and the model tries again, up to 3 times. The
score is how often, and how fast, a complete call follows. A call that copies
the cut-off marker into its arguments would corrupt a file and is not a success.

Usage: cutoff_bench.py --server http://127.0.0.1:PORT --request request.json --output out.jsonl
request.json is one real Whim request body (system prompt and tool schemas).
"""
from __future__ import annotations

import argparse
import json
import urllib.request
from concurrent.futures import ThreadPoolExecutor

CUT = "…[cut off]"
OLD = (" (the response reached the output token limit, so the arguments were cut off; send a shorter call, "
       "for example write a large file in several smaller edits)")
ADVICE = {
    "edit": "For edit, `old` only needs the few lines that pick out the spot (they must occur once in the file), and a large change can be several smaller edits.",
    "write": "For a long file, write the first part, then add the rest with edits.",
}
PY = "def area(w, h):\n    return w * h\n\n\ndef perimeter(w, h):\n    return 2 * (w + h)\n\n\ndef scale(w, h, k):\n    return w * k, h * k\n\n\ndef fits(w, h, W, H):\n    return w <= W and h <= H\n\n\ndef rotate(w, h):\n    return h, w\n\n\ndef ratio(w, h):\n    return w / h\n"
SCENARIOS = {
    "write-tests": ("Create tests/test_slug.py with at least 12 separate pytest test functions for slug.slugify(text), which lowercases text, turns runs of non-alphanumeric characters into one hyphen and strips hyphens at the ends. The directory exists; write the file now.", None),
    "write-cli": ("Create todo.py: an argparse CLI with add, list, done, remove and clear subcommands that stores items in todo.json. Write the file now.", None),
    "write-doc": ("Create CONTRIBUTING.md with sections on setup, branches, commit messages, tests, code style, reviews and releases, a few sentences each. Write the file now.", None),
    "edit-all": ("Add type hints and a docstring with an example to every function in rect.py.", ("rect.py", PY)),
}


def salvage(raw: str, clip: int | None) -> str:
    """Close a cut-off flat argument object (scenarios use flat string arguments)."""
    for tail in (CUT + '"}', '"}', "}"):
        base = raw[:-1] if raw.endswith("\\") else raw
        try:
            d = json.loads(base + tail)
        except json.JSONDecodeError:
            continue
        if clip is not None:
            d = {k: (v[:clip] + CUT if isinstance(v, str) and len(v) > clip else v) for k, v in d.items()}
        return json.dumps(d, ensure_ascii=False)
    return "{}"


def new_hint(name: str, raw: str, n: int, shown: bool) -> str:
    where = "; the call is shown above up to the cut" if shown else ""
    return (f" (your reply reached the output token limit after {n} tokens while writing this call, {len(raw)} characters into its "
            f"arguments, so it was cut off and nothing ran{where}. Every call must fit within the limit. "
            f"{ADVICE.get(name, 'Send shorter arguments, splitting the work across several calls.')})")


VARIANTS = {
    "empty+old-hint": (lambda raw: "{}", lambda n, raw, t: OLD),
    "empty+new-hint": (lambda raw: "{}", lambda n, raw, t: new_hint(n, raw, t, False)),
    "full+new-hint": (lambda raw: salvage(raw, None), lambda n, raw, t: new_hint(n, raw, t, True)),
    "clipped+new-hint": (lambda raw: salvage(raw, 60), lambda n, raw, t: new_hint(n, raw, t, True)),
}


def call(server: str, req: dict, messages: list, seed: int, limit: int) -> dict:
    body = {k: req[k] for k in ("tools", "tool_choice") if k in req}
    body.update(messages=messages, seed=seed, temperature=0.7, max_tokens=limit, cache_prompt=True, stream=False, model="m")
    r = urllib.request.Request(server + "/v1/chat/completions", json.dumps(body).encode(), {"Content-Type": "application/json"})
    with urllib.request.urlopen(r, timeout=1800) as f:
        d = json.load(f)
    m = d["choices"][0]["message"]
    return {"finish": d["choices"][0]["finish_reason"], "content": m.get("content"), "calls": m.get("tool_calls") or [], "usage": d["usage"]}


def cut_call(res: dict):
    if res["finish"] != "length" or not res["calls"]:
        return None
    return res["calls"][-1]


def chain(server, req, base, first, variant, seed, limit, retries=3) -> dict:
    replay, hint = VARIANTS[variant]
    messages, res, outcome, tokens, prompt = list(base), first, [], 0, 0
    for _ in range(retries):
        c = cut_call(res)
        raw, name = c["function"]["arguments"], c["function"]["name"]
        messages.append({"role": "assistant", "content": res["content"] or None,
                         "tool_calls": [{"id": c["id"], "type": "function", "function": {"name": name, "arguments": replay(raw)}}]})
        messages.append({"role": "tool", "tool_call_id": c["id"], "content":
                         f"error: arguments are not valid JSON: EOF while parsing a string{hint(name, raw, limit)}. Send the arguments as a JSON object."})
        res = call(server, req, messages, seed, limit)
        tokens += res["usage"]["completion_tokens"]
        prompt = res["usage"]["prompt_tokens"]
        copied = any(CUT in json.dumps(c["function"]["arguments"], ensure_ascii=False) for c in res["calls"])
        kind = "cut" if cut_call(res) else "copied-marker" if copied else "call" if res["calls"] else "text-cut" if res["finish"] == "length" else "text"
        outcome.append(kind)
        if kind != "cut":
            break
    return {"outcome": outcome, "output_tokens": tokens, "last_prompt_tokens": prompt,
            "next": [(c["function"]["name"], c["function"]["arguments"][:200]) for c in res["calls"]]}


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--server", required=True)
    p.add_argument("--request", required=True)
    p.add_argument("--output", required=True)
    p.add_argument("--limit", type=int, default=256)
    p.add_argument("--seeds", type=int, default=3)
    p.add_argument("--parallel", type=int, default=4)
    a = p.parse_args()
    req = json.load(open(a.request, encoding="utf8"))
    system = req["messages"][0]

    def base_for(name):
        prompt, file = SCENARIOS[name]
        msgs = [system, {"role": "user", "content": prompt}]
        if file:
            msgs += [{"role": "assistant", "content": None, "tool_calls": [{"id": "r1", "type": "function", "function": {"name": "read", "arguments": json.dumps({"path": file[0]})}}]},
                     {"role": "tool", "tool_call_id": "r1", "content": file[1]}]
        return msgs

    with ThreadPoolExecutor(a.parallel) as ex, open(a.output, "w", encoding="utf8") as out:
        starts = [(s, seed) for s in SCENARIOS for seed in range(a.seeds)]
        firsts = list(ex.map(lambda x: call(a.server, req, base_for(x[0]), x[1], a.limit), starts))
        jobs = []
        for (s, seed), first in zip(starts, firsts):
            if cut_call(first) is None:
                print(f"{s} seed {seed}: first call not cut off ({first['finish']}), not usable", flush=True)
                continue
            jobs += [(s, seed, v, ex.submit(chain, a.server, req, base_for(s), first, v, seed + 100, a.limit)) for v in VARIANTS]
        for s, seed, v, fut in jobs:
            row = {"scenario": s, "seed": seed, "variant": v, "limit": a.limit, **fut.result()}
            out.write(json.dumps(row) + "\n")
            out.flush()
            print(s, seed, v, row["outcome"], row["output_tokens"], flush=True)


if __name__ == "__main__":
    main()
