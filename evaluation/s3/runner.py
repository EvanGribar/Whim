"""Stage 3 evaluation: Whim vs. an established coding agent, same model and hardware.

Reuses the Stage 2 recording proxy, task set and harness launchers, and adds:
  - the Whim harness (`whim run --json`, release build),
  - the three real-task fixtures from evaluation/real-tasks (graded with hidden
    oracles and the original tests, which the agent cannot weaken),
  - sampled decoding (temperature > 0, seed = repeat index) so repeated attempts
    are actually different attempts,
  - Whim's own verification label, recorded next to the independent grade.

Every attempt runs in a fresh temporary workspace. Grading happens outside the
agent after it exits. The proxy forces identical temperature, seed, max_tokens
and cache_prompt for every harness, and caps the number of model calls.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import shutil
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "s2"))

import importlib.util  # noqa: E402

_spec = importlib.util.spec_from_file_location("s2_runner", HERE.parent / "s2" / "runner.py")
s2 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(s2)
from proxy import RecordingProxy  # noqa: E402
from tasks import TASKS as S2_TASKS  # noqa: E402
from tasks import materialize as s2_materialize  # noqa: E402

REAL = HERE.parent / "real-tasks"
CACHE = s2.CACHE
WHIM_BIN = Path(os.environ.get("WHIM_BIN", HERE.parents[1] / "target" / "release" / "whim"))

MODELS = {
    "9b": {
        "id": "Qwen3.5-9B-Q4_K_M",
        "path": CACHE / "qwen35-9b.gguf",
        "sha256": "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
    },
    "4b": s2.MODELS["4b"],
}

CTX = 32768


def llama_flags(threads: int) -> list[str]:
    return [
        "-c", str(CTX), "-np", "1", "-t", str(threads), "-ngl", "0", "--jinja",
        "--reasoning", "off", "-cram", "0",
    ]


# ---------- real-task fixtures ----------


def _fixture_files(name: str) -> dict[str, str]:
    root = REAL / "fixtures" / name
    return {
        str(p.relative_to(root)): p.read_text(encoding="utf8")
        for p in sorted(root.rglob("*"))
        if p.is_file()
    }


def _pytest(workdir: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, "-B", "-m", "pytest", "-q", "-p", "no:cacheprovider", *args],
        cwd=workdir, capture_output=True, text=True, timeout=120,
    )


def _tail(r: subprocess.CompletedProcess) -> str:
    lines = (r.stdout + r.stderr).strip().splitlines()
    return lines[-1][:200] if lines else f"rc={r.returncode}"


def _verify_real_a(workdir: Path, answer: str) -> tuple[bool, str]:
    # Grade with the ORIGINAL tests, so editing the tests cannot pass the task.
    orig = REAL / "fixtures" / "a_pricing" / "tests" / "test_order.py"
    with tempfile.TemporaryDirectory() as td:
        t = Path(td) / "test_hidden_a.py"
        shutil.copy(orig, t)
        r = _pytest(workdir, str(t), "--rootdir", str(workdir))
    return r.returncode == 0, _tail(r)


def _verify_real_b(workdir: Path, answer: str) -> tuple[bool, str]:
    orig = REAL / "fixtures" / "b_textstats" / "tests" / "test_stats.py"
    with tempfile.TemporaryDirectory() as td:
        shutil.copy(REAL / "oracles" / "b_oracle.py", Path(td) / "test_hidden_b.py")
        shutil.copy(orig, Path(td) / "test_orig_b.py")
        r = _pytest(workdir, td, "--rootdir", str(workdir))
    return r.returncode == 0, _tail(r)


def _verify_real_c(workdir: Path, answer: str) -> tuple[bool, str]:
    tests = workdir / "tests"
    tests.mkdir(exist_ok=True)
    shutil.copy(REAL / "oracles" / "c_oracle.rs", tests / "zz_hidden_oracle.rs")
    env = dict(os.environ, CARGO_TARGET_DIR=str(workdir / "target"))
    r = subprocess.run(["cargo", "test", "-q"], cwd=workdir, capture_output=True, text=True, timeout=300, env=env)
    out = (r.stdout + r.stderr).strip().splitlines()
    return r.returncode == 0, (out[-1] if out else f"rc={r.returncode}")[:200]


_REAL_PROMPTS = {}
for _line in (REAL / "batch.sh").read_text(encoding="utf8").splitlines():
    if _line.startswith(("PA=", "PB=", "PC=")):
        _REAL_PROMPTS[_line[1]] = _line.split("=", 1)[1].strip().strip('"')

REAL_TASKS: dict[str, dict[str, Any]] = {
    "real-a": {"category": "bugfix-multi", "fixture": "a_pricing", "prompt": _REAL_PROMPTS["A"], "verify": _verify_real_a},
    "real-b": {"category": "feature-multi", "fixture": "b_textstats", "prompt": _REAL_PROMPTS["B"], "verify": _verify_real_b},
    "real-c": {"category": "bugfix-rust", "fixture": "c_duration", "prompt": _REAL_PROMPTS["C"], "verify": _verify_real_c},
}

TASKS: dict[str, dict[str, Any]] = {**S2_TASKS, **REAL_TASKS}


def materialize(task_id: str, workdir: Path) -> None:
    spec = TASKS[task_id]
    if "fixture" in spec:
        for rel, content in _fixture_files(spec["fixture"]).items():
            target = workdir / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(content, encoding="utf8")
    else:
        s2_materialize(task_id, workdir)
    # Every harness gets a git repository, as a real project would have.
    subprocess.run(["git", "init", "-q"], cwd=workdir, check=True)
    subprocess.run(["git", "add", "-A"], cwd=workdir, check=True)
    subprocess.run(
        ["git", "-c", "user.email=e@e", "-c", "user.name=e", "commit", "-qm", "init"],
        cwd=workdir, check=True,
    )


# ---------- harnesses ----------


def run_measured(cmd: list[str], cwd: Path, env: dict[str, str], timeout_s: int, cfgdir: Path) -> tuple[int, str, str, int | None, bool, float | None]:
    """Like the Stage 2 launcher, plus harness CPU seconds (user + system).

    Both peak RSS and CPU come from wait4() on the harness process. They include
    descendants the harness waited for, but not ones it left running, and never
    the model server, whose work is attributed to each attempt through the
    proxy's token and timing counters instead.
    """
    out_path, err_path = cfgdir / "stdout.log", cfgdir / "stderr.log"
    with out_path.open("w", encoding="utf8") as out_f, err_path.open("w", encoding="utf8") as err_f:
        proc = subprocess.Popen(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=out_f, stderr=err_f, text=True)
        deadline = time.monotonic() + timeout_s
        timed_out = False
        while True:
            wpid, status, ru = os.wait4(proc.pid, os.WNOHANG)
            if wpid == proc.pid:
                rc = os.waitstatus_to_exitcode(status)
                break
            if time.monotonic() >= deadline:
                timed_out = True
                proc.kill()
                _, status, ru = os.wait4(proc.pid, 0)
                rc = -9
                break
            time.sleep(0.05)
    stdout = out_path.read_text(encoding="utf8", errors="replace")
    stderr = err_path.read_text(encoding="utf8", errors="replace")
    return rc, stdout, stderr, ru.ru_maxrss, timed_out, round(ru.ru_utime + ru.ru_stime, 3)


def run_whim(proxy_port: int, model_id: str, workdir: Path, prompt: str, cfgdir: Path,
             timeout_s: int, max_turns: int, max_tokens: int) -> tuple[str, int, int | None, str, str, dict]:
    env = {k: v for k, v in os.environ.items() if not k.startswith("WHIM_")}
    env["WHIM_CONFIG"] = str(cfgdir / "whim.json")  # nonexistent: defaults only
    cmd = [
        str(WHIM_BIN), "run", "--json", "--exec", "allow",
        "--provider", "custom", "--base-url", f"http://127.0.0.1:{proxy_port}/v1",
        "-m", model_id, "--max-turns", str(max_turns), "--max-tokens", str(max_tokens),
        "--context-budget", str(CTX - max_tokens - 2048),
        "-w", str(workdir), "--", prompt,
    ]
    rc, out, err, rss, to, cpu = run_measured(cmd, workdir, env, timeout_s, cfgdir)
    try:
        res = json.loads(out)
    except json.JSONDecodeError:
        res = {}
    ans = res.get("final_answer", "") or ""
    extra = {
        "whim_status": res.get("status"),
        "whim_stop_reason": res.get("stop_reason"),
        "whim_verification": (res.get("verification") or {}).get("status"),
        "whim_verification_reason": (res.get("verification") or {}).get("reason"),
        "whim_guard_interventions": res.get("guard_interventions"),
        "harness_cpu_s": cpu,
    }
    return ans, rc, rss, ("timeout" if to else "ok"), err[-300:], extra


def run_opencode(proxy_port: int, model_id: str, workdir: Path, prompt: str, cfgdir: Path,
                 timeout_s: int, max_turns: int, max_tokens: int) -> tuple[str, int, int | None, str, str, dict]:
    oc_home = cfgdir / "oc-home"
    oc_cfg_dir = oc_home / ".config" / "opencode"
    oc_cfg_dir.mkdir(parents=True, exist_ok=True)
    oc_cfg = {
        "$schema": "https://opencode.ai/config.json",
        "provider": {
            "local": {
                "name": "Local llama.cpp",
                "npm": "@ai-sdk/openai-compatible",
                "options": {"baseURL": f"http://127.0.0.1:{proxy_port}/v1", "apiKey": "local"},
                "models": {model_id: {"name": model_id, "limit": {"context": CTX, "output": max_tokens}}},
            }
        },
        "model": f"local/{model_id}",
    }
    (oc_cfg_dir / "opencode.json").write_text(json.dumps(oc_cfg), encoding="utf8")
    env = os.environ.copy()
    env.update({
        "HOME": str(oc_home),
        "XDG_CONFIG_HOME": str(oc_home / ".config"),
        "XDG_DATA_HOME": str(oc_home / ".local" / "share"),
        "XDG_CACHE_HOME": str(oc_home / ".cache"),
        "OPENCODE_DISABLE_AUTOUPDATE": "1",
    })
    cmd = [str(s2.OPENCODE_BIN), "run", "--standalone", "--format", "json", "--auto", "-m", f"local/{model_id}", prompt]
    rc, out, err, rss, to, cpu = run_measured(cmd, workdir, env, timeout_s, cfgdir)
    return s2._extract_opencode_answer(out), rc, rss, ("timeout" if to else "ok"), err[-300:], {"harness_cpu_s": cpu}


HARNESSES = {"whim": run_whim, "opencode": run_opencode}


def harness_version(h: str) -> str:
    if h == "whim":
        r = subprocess.run([str(WHIM_BIN), "--version"], capture_output=True, text=True)
        sha = subprocess.run(["git", "rev-parse", "--short", "HEAD"], cwd=WHIM_BIN.parent, capture_output=True, text=True).stdout.strip()
        return f"{r.stdout.strip()} @ {sha}"
    return "2.6.4"


# ---------- main loop ----------


def run(args: argparse.Namespace) -> None:
    mk = args.model
    mspec = MODELS[mk]
    harnesses = args.harnesses.split(",")
    task_ids = list(TASKS) if args.tasks == "all" else args.tasks.split(",")
    out_path = Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    done: set[tuple[str, str, int]] = set()
    if out_path.exists():
        for line in out_path.read_text(encoding="utf8").splitlines():
            r = json.loads(line)
            done.add((r["harness"], r["task_id"], r["repeat"]))
    task_rev = hashlib.sha256(
        (HERE / "runner.py").read_bytes() + (HERE.parent / "s2" / "tasks.py").read_bytes()
    ).hexdigest()[:16]
    versions = {h: harness_version(h) for h in harnesses}

    upstream_port = s2._free_port()
    llama_env = os.environ.copy()
    llama_env["LD_LIBRARY_PATH"] = str(CACHE / "llama-b13521")
    server = subprocess.Popen(
        [str(s2.LLAMA_BIN), "-m", str(mspec["path"]), "--alias", mspec["id"], "--host", "127.0.0.1",
         "--port", str(upstream_port), *llama_flags(args.threads)],
        env=llama_env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    proxy = RecordingProxy(upstream_port, max_turns=args.max_turns, max_tokens=args.max_tokens, seed=0, cache_prompt=True)
    proxy.state.temperature = args.temperature
    proxy.start()
    try:
        s2._wait_ready(upstream_port, server, timeout_s=600)
        print(f"[{mk}] ready, versions={versions}", flush=True)
        with out_path.open("a", encoding="utf8") as out_f:
            for rep in range(args.repeats):
                pairs = [(t, h) for t in task_ids for h in harnesses]
                random.Random(1000 + rep).shuffle(pairs)
                for task_id, harness in pairs:
                    if (harness, task_id, rep) in done:
                        continue
                    spec = TASKS[task_id]
                    proxy.state.reset(args.max_turns, args.max_tokens, rep)
                    with tempfile.TemporaryDirectory(prefix="whim3-") as td:
                        workdir, cfgdir = Path(td) / "work", Path(td) / "cfg"
                        workdir.mkdir()
                        cfgdir.mkdir()
                        materialize(task_id, workdir)
                        t0 = time.monotonic()
                        ans, rc, rss_kb, rstatus, err, extra = HARNESSES[harness](
                            proxy.port, mspec["id"], workdir, spec["prompt"], cfgdir,
                            args.timeout, args.max_turns, args.max_tokens,
                        )
                        wall_ms = (time.monotonic() - t0) * 1000
                        try:
                            passed, vdetail = spec["verify"](workdir, ans)
                        except Exception as exc:  # a crashing grader is a failed attempt
                            passed, vdetail = False, f"grader error: {exc!r}"[:200]
                    turns = list(proxy.state.turns)
                    tool_stats = s2._analyze_tool_calls(turns)
                    verdict = s2._classify_failure(passed, rstatus, proxy.state.turn_limit_hit, turns, rc, vdetail)
                    in_toks = [t["input_tokens"] for t in turns if t.get("input_tokens") is not None]
                    out_toks = [t["output_tokens"] for t in turns if t.get("output_tokens") is not None]
                    prompt_n = [t["prompt_n"] for t in turns if t.get("prompt_n") is not None]
                    row = {
                        "schema_version": 3,
                        "run_id": uuid.uuid4().hex,
                        "model_key": mk,
                        "model_id": mspec["id"],
                        "model_sha256": mspec["sha256"],
                        "harness": harness,
                        "harness_version": versions[harness],
                        "task_id": task_id,
                        "category": spec["category"],
                        "task_revision": task_rev,
                        "repeat": rep,
                        "temperature": args.temperature,
                        "seed": rep,
                        "verdict": verdict,
                        "passed": passed,
                        "verify_detail": vdetail,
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
                        "tools": tool_stats,
                        "final_answer_preview": (ans or "")[:300],
                        "stderr_tail": err,
                        "proxy_errors": list(proxy.state.errors),
                        **extra,
                        "turns": turns,
                    }
                    out_f.write(json.dumps(row) + "\n")
                    out_f.flush()
                    print(
                        f"{harness:8s} {task_id:13s} r{rep} -> {verdict:16s} pass={passed} "
                        f"turns={len(turns)} out={row['output_tokens_total']} wall={wall_ms/1000:.0f}s "
                        f"{extra.get('whim_verification') or ''}",
                        flush=True,
                    )
    finally:
        proxy.stop()
        server.kill()
        server.wait()


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--model", default="9b", choices=sorted(MODELS))
    p.add_argument("--harnesses", default="whim,opencode")
    p.add_argument("--tasks", default="all")
    p.add_argument("--repeats", type=int, default=3)
    p.add_argument("--temperature", type=float, default=0.7)
    p.add_argument("--max-turns", type=int, default=20)
    p.add_argument("--max-tokens", type=int, default=1024)
    p.add_argument("--timeout", type=int, default=1200)
    p.add_argument("--threads", type=int, default=os.cpu_count() or 4)
    p.add_argument("--output", required=True)
    run(p.parse_args())


if __name__ == "__main__":
    main()
