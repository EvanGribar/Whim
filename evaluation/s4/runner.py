"""Stage 4 runner: harder self-authored tasks, more models, more agents.

Same fairness rules as Stage 3 (see PROTOCOL.md): every agent reaches the
model only through the Stage 2 recording proxy, which forces temperature,
seed, max_tokens and cache_prompt and caps model calls per attempt. Each
attempt runs in a fresh temporary git workspace; grading happens afterwards,
outside the agent, with hidden tests.

Usage:
  runner.py --set dev --model qwen35-9b --harnesses whim --output results/x.jsonl
  runner.py --set holdout --model gptoss-20b --harnesses whim,pi --repeats 2 ...
  runner.py --set s3 ...   (the Stage 3 tasks, as a regression suite)
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
import random
import subprocess
import sys
import tempfile
import time
import urllib.request
import uuid
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "s2"))

_spec = importlib.util.spec_from_file_location("s3_runner", HERE.parent / "s3" / "runner.py")
s3 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(s3)
s2 = s3.s2
from common import apply_task, grade, load_tasks  # noqa: E402
from proxy import RecordingProxy  # noqa: E402

CACHE = s2.CACHE
CTX = 32768

# Thinking off unless the model only exists as a reasoning model.
MODELS: dict[str, dict[str, Any]] = {
    "qwen35-9b": {"id": "Qwen3.5-9B-Q4_K_M", "path": CACHE / "qwen35-9b.gguf",
                  "sha256": "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
                  "flags": ["--reasoning", "off"], "reasoning": False},
    "qwen35-9b-think": {"id": "Qwen3.5-9B-Q4_K_M", "path": CACHE / "qwen35-9b.gguf",
                        "sha256": "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
                        "flags": ["--reasoning", "on", "--reasoning-format", "deepseek"], "reasoning": True},
    "gptoss-20b": {"id": "gpt-oss-20b-MXFP4", "path": CACHE / "gptoss-20b.gguf", "sha256": "be37a636aca0fc1aae0d32325f82f6b4d21495f06823b5fbc1898ae0303e9935",
                   "flags": ["--reasoning-format", "deepseek"], "reasoning": True},
    "ministral3-8b": {"id": "Ministral-3-8B-Q4_K_M", "path": CACHE / "ministral3-8b.gguf", "sha256": "33e7a72cf5e6e2cfc2f2847075acc013d68bba023e35310cef86b5cf8fdca761",
                      "flags": [], "reasoning": False},
    "qwen3-4b": {"id": "Qwen3-4B-Instruct-2507-Q4_K_M", "path": CACHE / "qwen3-4b.gguf", "sha256": "3605803b982cb64aead44f6c1b2ae36e3acdb41d8e46c8a94c6533bc4c67e597",
                 "flags": [], "reasoning": False},
}


def llama_flags(model: dict[str, Any], threads: int) -> list[str]:
    return ["-c", str(CTX), "-np", "1", "-t", str(threads), "-ngl", "0", "--jinja", "-cram", "0", *model["flags"]]


# ---------- harnesses (Whim and OpenCode come from Stage 3) ----------


def run_pi(proxy_port: int, model_id: str, workdir: Path, prompt: str, cfgdir: Path,
           timeout_s: int, max_turns: int, max_tokens: int, reasoning: bool = False) -> tuple[str, int, int | None, str, str, dict]:
    agent_dir = cfgdir / "pi-agent"
    agent_dir.mkdir(parents=True, exist_ok=True)
    models_json = {"providers": {"local": {
        "baseUrl": f"http://127.0.0.1:{proxy_port}/v1", "api": "openai-completions", "apiKey": "local",
        "models": [{"id": model_id, "contextWindow": CTX, "maxTokens": max_tokens, "reasoning": reasoning}],
    }}}
    (agent_dir / "models.json").write_text(json.dumps(models_json), encoding="utf8")
    env = os.environ.copy()
    env["PATH"] = f"{s2.NODE_BIN.parent}:{os.environ.get('PATH', '/usr/bin:/bin')}"
    env["PI_CODING_AGENT_DIR"] = str(agent_dir)
    env["HOME"] = str(cfgdir)
    cmd = [
        str(s2.NODE_BIN), str(s2.PI_CLI), "--print", "--mode", "json", "--no-session", "--no-extensions", "--no-mcp", "--offline",
        "--agent-dir", str(agent_dir), "--no-skills", "--no-prompt-templates", "--no-themes", "--no-context-files",
        "--thinking", "medium" if reasoning else "off",
        "--provider", "local", "--model", model_id, prompt,
    ]
    rc, out, err, rss, to, cpu = s3.run_measured(cmd, workdir, env, timeout_s, cfgdir)
    return s2._extract_pi_answer(out), rc, rss, ("timeout" if to else "ok"), err[-300:], {"harness_cpu_s": cpu}


def run_whim(*a, reasoning: bool = False, **kw):
    return s3.run_whim(*a, **kw)


def run_opencode(*a, reasoning: bool = False, **kw):
    return s3.run_opencode(*a, **kw)


HARNESSES = {"whim": run_whim, "opencode": run_opencode, "pi": run_pi}
VERSIONS = {"opencode": "2.6.4", "pi": "1.10.0"}


# ---------- task sets ----------


def whim_version() -> str:
    """Version, the commit named in WHIM_BUILD_COMMIT, and the binary's hash."""
    binary = Path(os.environ.get("WHIM_BIN", s3.WHIM_BIN))
    out = subprocess.run([str(binary), "--version"], capture_output=True, text=True, check=True).stdout.strip()
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()[:12]
    return f"{out} @ {os.environ.get('WHIM_BUILD_COMMIT', 'unknown')} sha256:{digest}"


def task_set(name: str) -> dict[str, dict[str, Any]]:
    if name == "s3":
        return {tid: dict(spec, id=tid, set="s3", max_turns=20) for tid, spec in s3.TASKS.items()}
    return load_tasks(name)


def materialize(spec: dict[str, Any], workdir: Path) -> None:
    if spec["set"] == "s3":
        s3.materialize(spec["id"], workdir)
    else:
        apply_task(spec, workdir)


def run_grade(spec: dict[str, Any], workdir: Path, answer: str) -> tuple[bool, str]:
    if spec["set"] == "s3":
        return spec["verify"](workdir, answer)
    return grade(spec, workdir, answer)


# ---------- per-attempt recovery and termination analysis ----------


def recovery_stats(turns: list[dict[str, Any]]) -> dict[str, Any]:
    """Cut-off tool calls (output hit max_tokens mid-call) and server errors,
    and whether the attempt kept going with successful model calls after them."""
    cutoff = [i for i, t in enumerate(turns) if t.get("finish_reason") == "length" and t.get("tool_calls")]
    length_any = [i for i, t in enumerate(turns) if t.get("finish_reason") == "length"]
    server_err = [i for i, t in enumerate(turns) if (t.get("http_status") or 200) >= 500]
    problems = sorted(set(cutoff) | set(server_err))
    last_ok = max((i for i, t in enumerate(turns) if (t.get("http_status") or 200) < 400), default=-1)
    return {
        "cutoff_tool_calls": len(cutoff),
        "length_stops": len(length_any),
        "server_errors": len(server_err),
        "recovered_after_problem": (last_ok > problems[-1]) if problems else None,
    }


def terminated_cleanly(harness: str, rstatus: str, rc: int, turn_limit_hit: bool, extra: dict[str, Any]) -> bool:
    if rstatus != "ok" or turn_limit_hit:
        return False
    if harness == "whim":
        return extra.get("whim_status") == "completed"
    return rc == 0


# ---------- main loop ----------


def _health(port: int) -> bool:
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=5) as r:
            return r.status == 200
    except Exception:
        return False


def _wait_idle(port: int, timeout_s: float = 600) -> None:
    """After a killed attempt, let the server finish the request it was still
    generating, so that request is neither billed to nor slows the next attempt."""
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/slots", timeout=5) as r:
                if not any(s.get("is_processing") for s in json.load(r)):
                    return
        except Exception:
            return
        time.sleep(1)


def run(args: argparse.Namespace) -> None:
    mspec = MODELS[args.model]
    harnesses = args.harnesses.split(",")
    tasks = task_set(args.set)
    task_ids = list(tasks) if args.tasks == "all" else args.tasks.split(",")
    out_path = Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    done: set[tuple[str, str, int]] = set()
    if out_path.exists():
        for line in out_path.read_text(encoding="utf8").splitlines():
            r = json.loads(line)
            done.add((r["harness"], r["task_id"], r["repeat"]))
    task_files = [HERE / "common.py"] + sorted(
        p for d in ("tasks", "fixtures") for p in (HERE / d).rglob("*") if p.is_file() and "__pycache__" not in p.parts
    )
    task_rev = hashlib.sha256(b"".join(p.read_bytes() for p in task_files)).hexdigest()[:16]
    versions = {h: (whim_version() if h == "whim" else VERSIONS[h]) for h in harnesses}

    server = None
    upstream_port = args.upstream_port or s2._free_port()
    if not args.upstream_port:
        llama_env = dict(os.environ, LD_LIBRARY_PATH=str(CACHE / "llama-b13521"))
        server = subprocess.Popen(
            [str(s2.LLAMA_BIN), "-m", str(mspec["path"]), "--alias", mspec["id"], "--host", "127.0.0.1",
             "--port", str(upstream_port), *llama_flags(mspec, args.threads)],
            env=llama_env, stdout=subprocess.DEVNULL, stderr=open(out_path.with_suffix(".server.log"), "a"),
        )
    proxy = RecordingProxy(upstream_port, max_turns=args.max_turns, max_tokens=args.max_tokens, seed=0, cache_prompt=True)
    proxy.state.temperature = args.temperature
    proxy.start()
    try:
        if server is not None:
            s2._wait_ready(upstream_port, server, timeout_s=900)
        else:
            deadline = time.monotonic() + 900  # a cold 12 GB model takes minutes to load
            while not _health(upstream_port):
                if time.monotonic() > deadline:
                    raise SystemExit("no healthy model server on --upstream-port")
                time.sleep(2)
        print(f"[{args.model}] ready, set={args.set} versions={versions}", flush=True)
        with out_path.open("a", encoding="utf8") as out_f:
            for rep in range(args.repeats):
                pairs = [(t, h) for t in task_ids for h in harnesses]
                random.Random(4000 + rep).shuffle(pairs)
                for task_id, harness in pairs:
                    if (harness, task_id, rep) in done:
                        continue
                    spec = tasks[task_id]
                    max_turns = int(spec.get("max_turns", args.max_turns))
                    if server is not None or args.exclusive:
                        _wait_idle(upstream_port)
                    proxy.state.reset(max_turns, args.max_tokens, rep)
                    with tempfile.TemporaryDirectory(prefix="whim4-") as td:
                        workdir, cfgdir = Path(td) / "work", Path(td) / "cfg"
                        workdir.mkdir()
                        cfgdir.mkdir()
                        materialize(spec, workdir)
                        t0 = time.monotonic()
                        ans, rc, rss_kb, rstatus, err, extra = HARNESSES[harness](
                            proxy.port, mspec["id"], workdir, spec["prompt"], cfgdir,
                            args.timeout, max_turns, args.max_tokens, reasoning=mspec["reasoning"],
                        )
                        wall_ms = (time.monotonic() - t0) * 1000
                        server_alive = (server is None or server.poll() is None) and _health(upstream_port)
                        try:
                            passed, vdetail = run_grade(spec, workdir, ans)
                        except Exception as exc:  # a crashing grader is a failed attempt
                            passed, vdetail = False, f"grader error: {exc!r}"[:200]
                    turns = list(proxy.state.turns)
                    in_toks = [t["input_tokens"] for t in turns if t.get("input_tokens") is not None]
                    out_toks = [t["output_tokens"] for t in turns if t.get("output_tokens") is not None]
                    prompt_n = [t["prompt_n"] for t in turns if t.get("prompt_n") is not None]
                    infra = []
                    if not server_alive:
                        infra.append("model server down")
                    if any(t.get("http_status") in (502, 504) for t in turns[:1]) and len(out_toks) == 0:
                        infra.append("proxy 502/504 before first model reply")
                    row = {
                        "schema_version": 4,
                        "run_id": uuid.uuid4().hex,
                        "set": args.set,
                        "model_key": args.model,
                        "model_id": mspec["id"],
                        "model_sha256": mspec["sha256"],
                        "reasoning": mspec["reasoning"],
                        "harness": harness,
                        "harness_version": versions[harness],
                        "task_id": task_id,
                        "category": spec["category"],
                        "task_revision": task_rev,
                        "repeat": rep,
                        "temperature": args.temperature,
                        "seed": rep,
                        "max_tokens": args.max_tokens,
                        "max_turns": max_turns,
                        "shared_server": server is None and not args.exclusive,
                        "passed": passed,
                        "verify_detail": vdetail,
                        "terminated_cleanly": terminated_cleanly(harness, rstatus, rc, proxy.state.turn_limit_hit, extra),
                        "infra_failure": infra,
                        "exit_code": rc,
                        "run_status": rstatus,
                        "turn_limit_hit": proxy.state.turn_limit_hit,
                        "wall_ms": round(wall_ms, 1),
                        "model_ms": round(sum(t.get("ms", 0) for t in turns), 1),
                        "turns_count": len(turns),
                        "input_tokens_total": sum(in_toks) if in_toks else None,
                        "output_tokens_total": sum(out_toks) if out_toks else None,
                        "prompt_eval_tokens_total": sum(prompt_n) if prompt_n else None,
                        "first_turn_input_tokens": in_toks[0] if in_toks else None,
                        "harness_peak_rss_kb": rss_kb,
                        **recovery_stats(turns),
                        "tools": s2._analyze_tool_calls(turns),
                        "final_answer_preview": (ans or "")[:300],
                        "stderr_tail": err,
                        "proxy_errors": list(proxy.state.errors),
                        **extra,
                        "turns": turns,
                    }
                    out_f.write(json.dumps(row) + "\n")
                    out_f.flush()
                    print(
                        f"{harness:8s} {task_id:20s} r{rep} pass={passed!s:5} clean={row['terminated_cleanly']!s:5} "
                        f"calls={len(turns)} out={row['output_tokens_total']} wall={wall_ms/1000:.0f}s "
                        f"cutoff={row['cutoff_tool_calls']} 5xx={row['server_errors']} {extra.get('whim_verification') or ''} "
                        f"{'INFRA:' + ','.join(infra) if infra else ''} | {vdetail[:60]}",
                        flush=True,
                    )
                    if not server_alive:
                        raise SystemExit("model server is down; stopping (rerun resumes)")
    finally:
        proxy.stop()
        if server is not None:
            server.kill()
            server.wait()


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--set", default="dev", choices=["dev", "holdout", "s3"])
    p.add_argument("--model", default="qwen35-9b", choices=sorted(MODELS))
    p.add_argument("--harnesses", default="whim")
    p.add_argument("--tasks", default="all")
    p.add_argument("--repeats", type=int, default=1)
    p.add_argument("--temperature", type=float, default=0.7)
    p.add_argument("--max-turns", type=int, default=20)
    p.add_argument("--max-tokens", type=int, default=1024)
    p.add_argument("--timeout", type=int, default=1800)
    p.add_argument("--threads", type=int, default=os.cpu_count() or 4)
    p.add_argument("--upstream-port", type=int, default=0,
                   help="use an already running model server, shared with other runners; wall times are then not comparable")
    p.add_argument("--exclusive", action="store_true",
                   help="this runner is the only user of --upstream-port, so attempts are serial and wall times comparable")
    p.add_argument("--output", required=True)
    run(p.parse_args())


if __name__ == "__main__":
    main()
