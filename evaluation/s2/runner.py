"""Stage 2 benchmark runner (runs inside WSL Ubuntu Linux).

Compares real pinned binaries of Pi 1.10.0, OpenCode v2.6.4, Loop 0.7.2,
and the minimal tool-loop baseline on the fresh held-out Stage 2 tasks.
"""
from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import os
import random
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path
from typing import Any

try:
    from .proxy import RecordingProxy
    from .tasks import TASKS, materialize
except ImportError:
    from proxy import RecordingProxy
    from tasks import TASKS, materialize

REPO_ROOT = Path(__file__).resolve().parents[2]
PILOT_DIR = REPO_ROOT / ".pilot"
HOME = Path.home()
CACHE = HOME / ".cache" / "whim2"
LLAMA_BIN = CACHE / "llama-b13521" / "llama-server"
LIBGOMP_DIR = CACHE / "libgomp" / "usr" / "lib" / "x86_64-linux-gnu"
NODE_BIN = CACHE / "node-v24.13.0-linux-x64" / "bin" / "node"
PI_CLI = CACHE / "node_modules" / "@earendil-works" / "pi-coding-agent" / "dist" / "bundle" / "cli.js"
OPENCODE_BIN = CACHE / "node_modules" / "@opencode" / "cli-linux-x64" / "bin" / "opencode"
LOOP_BIN = CACHE / "loop-x86_64-unknown-linux-gnu" / "loop"

MODELS = {
    "0.6b": {
        "id": "Qwen3-0.6B-Q4_K_M",
        "filename": "0.6.gguf",
        "sha256": "ac2d97712095a558e31573f62f466a3f9d93990898b0ec79d7c974c1780d524a",
    },
    "1.7b": {
        "id": "Qwen3-1.7B-Q4_K_M",
        "filename": "1.7.gguf",
        "sha256": "b139949c5bd74937ad8ed8c8cf3d9ffb1e99c866c823204dc42c0d91fa181897",
    },
    "4b": {
        "id": "Qwen3-4B-Instruct-2507-Q4_K_M",
        "filename": "qwen3-4b-instruct-2507.gguf",
        "sha256": "3605803b982cb64aead44f6c1b2ae36e3acdb41d8e46c8a94c6533bc4c67e597",
    },
}

HARNESS_VERSIONS = {
    "minimal": "stage2-minimal-v1",
    "pi": "1.10.0",
    "opencode": "2.6.4",
    "loop": "0.7.2",
}

LLAMA_FLAGS = ["-c", "16384", "-np", "1", "-t", "8", "-ngl", "0", "--reasoning", "off", "--jinja", "-cram", "0"]

MINIMAL_TOOLS = [
    {
        "type": "function",
        "function": {
            "name": "read",
            "description": "Read a file relative to the workspace.",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "write",
            "description": "Write full content to a file relative to the workspace.",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
                "required": ["path", "content"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "bash",
            "description": "Run a shell command in the workspace.",
            "parameters": {
                "type": "object",
                "properties": {"command": {"type": "string"}},
                "required": ["command"],
            },
        },
    },
]


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _read_rss_kb(pid: int) -> int | None:
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmHWM:"):
                return int(line.split()[1])
    except OSError:
        return None
    return None


def _http_json(port: int, path: str, body: dict | None = None, timeout: int = 120) -> tuple[int, dict]:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        payload = json.dumps(body).encode("utf8") if body is not None else None
        headers = {"Content-Type": "application/json"} if payload else {}
        conn.request("POST" if payload else "GET", path, body=payload, headers=headers)
        resp = conn.getresponse()
        raw = resp.read()
        return resp.status, json.loads(raw.decode("utf8")) if raw else {}
    finally:
        conn.close()


def _wait_ready(port: int, proc: subprocess.Popen, timeout_s: int = 90) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"llama-server exited early with code {proc.returncode}")
        try:
            st, _ = _http_json(port, "/health", timeout=2)
            if st == 200:
                return
        except OSError:
            pass
        time.sleep(0.25)
    raise TimeoutError("llama-server startup timeout")


def _safe_path(workdir: Path, rel: str) -> Path | None:
    try:
        target = (workdir / rel).resolve()
        target.relative_to(workdir.resolve())
        return target
    except Exception:
        return None


def run_minimal(proxy_port: int, model_id: str, workdir: Path, prompt: str, max_turns: int, timeout_s: int) -> tuple[str, int, int | None, str]:
    messages: list[dict[str, Any]] = [
        {"role": "system", "content": "You are a coding assistant. Use read, write, and bash tools to complete the task in the workspace. Be concise."},
        {"role": "user", "content": prompt},
    ]
    start = time.monotonic()
    final_text = ""
    exit_code = 0
    for _ in range(max_turns):
        rem = timeout_s - (time.monotonic() - start)
        if rem <= 0:
            return final_text, 124, None, "timeout"
        st, data = _http_json(
            proxy_port,
            "/v1/chat/completions",
            {"model": model_id, "messages": messages, "tools": MINIMAL_TOOLS},
            timeout=int(max(5, rem)),
        )
        if st == 429:
            return final_text, 0, None, "turn_limit"
        if st != 200:
            return final_text, 1, None, f"http_{st}"
        msg = data["choices"][0]["message"]
        tcs = msg.get("tool_calls") or []
        if not tcs:
            final_text = msg.get("content") or ""
            return final_text, exit_code, None, "ok"
        messages.append(msg)
        for tc in tcs:
            fn = tc.get("function") or {}
            name = fn.get("name")
            try:
                args = json.loads(fn.get("arguments") or "{}")
            except json.JSONDecodeError:
                args = {}
            if name == "read":
                p = _safe_path(workdir, str(args.get("path", "")))
                if p and p.is_file():
                    out = p.read_text(encoding="utf8", errors="replace")[:8000]
                else:
                    out = f"Error: file not found: {args.get('path')}"
            elif name == "write":
                p = _safe_path(workdir, str(args.get("path", "")))
                if p:
                    p.parent.mkdir(parents=True, exist_ok=True)
                    p.write_text(str(args.get("content", "")), encoding="utf8")
                    out = f"Wrote {args.get('path')}"
                else:
                    out = "Error: invalid path"
            elif name == "bash":
                try:
                    r = subprocess.run(
                        str(args.get("command", "")),
                        shell=True, cwd=workdir, capture_output=True, text=True, timeout=15,
                    )
                    out = (r.stdout + r.stderr)[:4000] or f"(exit {r.returncode})"
                except subprocess.TimeoutExpired:
                    out = "Error: command timed out"
            else:
                out = f"Error: unknown tool {name}"
            messages.append({"role": "tool", "tool_call_id": tc.get("id", ""), "content": out})
    return final_text, 0, None, "turn_limit"


def _run_subprocess_with_rss(cmd: list[str], cwd: Path, env: dict[str, str], timeout_s: int, cfgdir: Path) -> tuple[int, str, str, int | None, bool]:
    out_path = cfgdir / "stdout.log"
    err_path = cfgdir / "stderr.log"
    with out_path.open("w", encoding="utf8") as out_f, err_path.open("w", encoding="utf8") as err_f:
        proc = subprocess.Popen(
            cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=out_f, stderr=err_f, text=True
        )
        timed_out = False
        rss_kb = None
        pid = proc.pid
        deadline = time.monotonic() + timeout_s
        while True:
            wpid, status, rusage = os.wait4(pid, os.WNOHANG)
            if wpid == pid:
                rss_kb = rusage.ru_maxrss  # KB on Linux
                proc.returncode = os.waitstatus_to_exitcode(status)
                break
            if time.monotonic() >= deadline:
                timed_out = True
                proc.kill()
                _, status, rusage = os.wait4(pid, 0)
                rss_kb = rusage.ru_maxrss
                proc.returncode = -9
                break
            time.sleep(0.05)
    stdout = out_path.read_text(encoding="utf8", errors="replace") if out_path.exists() else ""
    stderr = err_path.read_text(encoding="utf8", errors="replace") if err_path.exists() else ""
    return proc.returncode or 0, stdout, stderr, rss_kb, timed_out


def _extract_pi_answer(stdout: str) -> str:
    last_text = ""
    for line in stdout.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            evt = json.loads(line)
        except json.JSONDecodeError:
            continue
        if evt.get("type") == "message_end":
            msg = evt.get("message") or {}
            if msg.get("role") == "assistant":
                parts = [c.get("text", "") for c in (msg.get("content") or []) if isinstance(c, dict) and c.get("type") == "text"]
                if parts:
                    last_text = "".join(parts)
    return last_text.strip()


def _extract_opencode_answer(stdout: str) -> str:
    texts: list[str] = []
    for line in stdout.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            evt = json.loads(line)
        except json.JSONDecodeError:
            continue
        if evt.get("type") == "text":
            part = evt.get("part") or {}
            if part.get("text"):
                texts.append(part["text"])
        elif evt.get("type") == "assistant" and isinstance(evt.get("text"), str):
            texts.append(evt["text"])
    return texts[-1].strip() if texts else ""


def _extract_loop_answer(stdout: str) -> str:
    last_text = ""
    for line in stdout.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            evt = json.loads(line)
        except json.JSONDecodeError:
            continue
        if evt.get("type") == "result":
            res = evt.get("result") or evt.get("text") or ""
            if isinstance(res, str) and res.strip():
                last_text = res.strip()
        elif isinstance(evt.get("text"), str) and evt["text"].strip():
            last_text = evt["text"].strip()
    return last_text


def run_pi(proxy_port: int, model_id: str, workdir: Path, prompt: str, cfgdir: Path, timeout_s: int) -> tuple[str, int, int | None, str, str]:
    agent_dir = cfgdir / "pi-agent"
    agent_dir.mkdir(parents=True, exist_ok=True)
    models_json = {
        "providers": {
            "local": {
                "baseUrl": f"http://127.0.0.1:{proxy_port}/v1",
                "api": "openai-completions",
                "apiKey": "local",
                "models": [{"id": model_id, "contextWindow": 16384, "maxTokens": 512, "reasoning": False}],
            }
        }
    }
    (agent_dir / "models.json").write_text(json.dumps(models_json), encoding="utf8")
    env = os.environ.copy()
    env["PATH"] = f"{NODE_BIN.parent}:/usr/bin:/bin"
    env["PI_CODING_AGENT_DIR"] = str(agent_dir)
    cmd = [
        str(NODE_BIN), str(PI_CLI),
        "--print", "--mode", "json",
        "--no-session", "--no-extensions", "--no-mcp",
        "--no-skills", "--no-prompt-templates", "--no-themes",
        "--no-context-files", "--thinking", "off",
        "--agent-dir", str(agent_dir),
        "--provider", "local", "--model", model_id,
        prompt,
    ]
    rc, out, err, rss, to = _run_subprocess_with_rss(cmd, workdir, env, timeout_s, cfgdir)
    ans = _extract_pi_answer(out)
    return ans, rc, rss, ("timeout" if to else "ok"), err[:300]


def run_opencode(proxy_port: int, model_id: str, workdir: Path, prompt: str, cfgdir: Path, timeout_s: int) -> tuple[str, int, int | None, str, str]:
    oc_home = cfgdir / "oc-home"
    oc_cfg_dir = oc_home / ".config" / "opencode"
    oc_cfg_dir.mkdir(parents=True, exist_ok=True)
    oc_cfg = {
        "$schema": "https://opencode.ai/config.json",
        "provider": {
            "local": {
                "name": "Local llama.cpp",
                "npm": "@ai-sdk/openai-compatible",
                "options": {
                    "baseURL": f"http://127.0.0.1:{proxy_port}/v1",
                    "apiKey": "local",
                },
                "models": {
                    model_id: {
                        "name": model_id,
                        "limit": {"context": 16384, "output": 512},
                    }
                },
            }
        },
        "model": f"local/{model_id}",
    }
    (oc_cfg_dir / "opencode.json").write_text(json.dumps(oc_cfg), encoding="utf8")
    env = os.environ.copy()
    env["HOME"] = str(oc_home)
    env["XDG_CONFIG_HOME"] = str(oc_home / ".config")
    env["XDG_DATA_HOME"] = str(oc_home / ".local" / "share")
    env["XDG_CACHE_HOME"] = str(oc_home / ".cache")
    env["OPENCODE_DISABLE_AUTOUPDATE"] = "1"
    cmd = [
        str(OPENCODE_BIN), "run",
        "--standalone", "--format", "json", "--auto",
        "-m", f"local/{model_id}",
        prompt,
    ]
    rc, out, err, rss, to = _run_subprocess_with_rss(cmd, workdir, env, timeout_s, cfgdir)
    ans = _extract_opencode_answer(out)
    return ans, rc, rss, ("timeout" if to else "ok"), err[:300]


def run_loop(proxy_port: int, model_id: str, workdir: Path, prompt: str, cfgdir: Path, timeout_s: int) -> tuple[str, int, int | None, str, str]:
    loop_home = cfgdir / "loop-home"
    agent_dir = loop_home / ".loop" / "agent"
    agent_dir.mkdir(parents=True, exist_ok=True)
    settings_json = {
        "providers": [
            {
                "id": "local",
                "name": "Local llama.cpp",
                "baseUrl": f"http://127.0.0.1:{proxy_port}/v1",
                "apiKeyEnv": "OPENAI_API_KEY",
                "allowPrivateAddresses": True,
                "direct": True,
            }
        ]
    }
    models_json = {
        "providers": {
            "local": {
                "baseUrl": f"http://127.0.0.1:{proxy_port}/v1",
                "api": "openai-completions",
                "apiKey": "local",
                "models": [
                    {
                        "id": model_id,
                        "name": model_id,
                        "contextWindow": 16384,
                        "maxTokens": 512,
                        "reasoning": False,
                    }
                ],
            }
        }
    }
    (agent_dir / "settings.json").write_text(json.dumps(settings_json), encoding="utf8")
    (agent_dir / "models.json").write_text(json.dumps(models_json), encoding="utf8")
    (agent_dir / "auth.json").write_text(json.dumps({"local": {"apiKey": "local"}}), encoding="utf8")
    env = os.environ.copy()
    env["HOME"] = str(loop_home)
    env["OPENAI_API_KEY"] = "local"
    cmd = [
        str(LOOP_BIN),
        "--cwd", str(workdir),
        "--provider", "local",
        "--model", model_id,
        "--no-context-files",
        "--no-web",
        "--permission-mode", "full-access",
        "--print", prompt,
        "--output-format", "stream-json",
    ]
    rc, out, err, rss, to = _run_subprocess_with_rss(cmd, workdir, env, timeout_s, cfgdir)
    ans = _extract_loop_answer(out)
    return ans, rc, rss, ("timeout" if to else "ok"), err[:300]


def _analyze_tool_calls(turns: list[dict[str, Any]]) -> dict[str, Any]:
    calls = []
    seen_reads: set[str] = set()
    written_paths: set[str] = set()
    repeated_reads = 0
    total_calls = 0
    for t in turns:
        for tc in t.get("tool_calls") or []:
            total_calls += 1
            name = (tc.get("name") or "").lower()
            raw_args = tc.get("arguments") or "{}"
            try:
                args = json.loads(raw_args)
            except Exception:
                args = {}
            path = args.get("path") or args.get("file_path") or args.get("file") or args.get("filePath")
            calls.append({"name": name, "path": path})
            if name in ("read", "read_file", "view"):
                if isinstance(path, str):
                    if path in seen_reads and path not in written_paths:
                        repeated_reads += 1
                    seen_reads.add(path)
            elif name in ("write", "edit", "write_file", "edit_file", "patch", "apply_patch"):
                if isinstance(path, str):
                    written_paths.add(path)
    return {
        "total_calls": total_calls,
        "repeated_reads": repeated_reads,
        "read_paths": sorted(seen_reads),
    }


def _classify_failure(passed: bool, run_status: str, turn_limit_hit: bool, turns: list[dict[str, Any]], rc: int, verify_detail: str) -> str:
    if passed:
        return "pass"
    if run_status == "timeout":
        return "timeout"
    if turn_limit_hit or run_status == "turn_limit":
        return "turn_limit"
    if not turns:
        return f"infra_no_turns_rc{rc}"
    if any(t.get("http_status") != 200 for t in turns):
        return "infra_http_error"
    if "missing" in verify_detail:
        return "missing_artifact"
    return "wrong_answer"


def _sha256_file(path: Path) -> str:
    with path.open("rb") as stream:
        if hasattr(hashlib, "file_digest"):
            return hashlib.file_digest(stream, "sha256").hexdigest()
        digest = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
        return digest.hexdigest()


def resolve_model_path(model_key: str, models_dir: Path | str | None = None) -> Path:
    if model_key not in MODELS:
        raise ValueError(f"Unknown model key: {model_key}")
    filename = MODELS[model_key]["filename"]
    if models_dir is not None:
        return Path(models_dir) / filename
    env_dir = os.environ.get("WHIM_MODELS_DIR", "").strip()
    if env_dir:
        return Path(env_dir) / filename
    candidates = [CACHE / "models" / filename, PILOT_DIR / filename]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return candidates[0]


def verify_model_file(
    model_key: str,
    path: Path | None = None,
    models_dir: Path | str | None = None,
) -> Path:
    if model_key not in MODELS:
        raise ValueError(f"Unknown model key: {model_key}")
    resolved = path if path is not None else resolve_model_path(model_key, models_dir=models_dir)
    if not resolved.is_file():
        raise FileNotFoundError(
            f"Model file for '{model_key}' not found at {resolved} "
            "(set --models-dir or WHIM_MODELS_DIR, or place weights in ~/.cache/whim2/models or .pilot/)"
        )
    expected = MODELS[model_key]["sha256"]
    actual = _sha256_file(resolved)
    if actual != expected:
        raise ValueError(
            f"SHA-256 mismatch for model '{model_key}' at {resolved}: "
            f"expected {expected}, got {actual}"
        )
    return resolved


def shuffle_seed(rep: int, model_key: str) -> int:
    digest = hashlib.sha256(f"{rep}:{model_key}".encode("utf8")).digest()
    return int.from_bytes(digest[:8], "big")


def shuffle_pairs(
    task_ids: list[str],
    harnesses: list[str],
    rep: int,
    model_key: str,
) -> list[tuple[str, str]]:
    pairs = [(t, h) for t in task_ids for h in harnesses]
    random.Random(shuffle_seed(rep, model_key)).shuffle(pairs)
    return pairs


def run_benchmark(args: argparse.Namespace) -> None:
    model_keys = args.models.split(",")
    harnesses = args.harnesses.split(",")
    task_ids = list(TASKS) if args.tasks == "all" else args.tasks.split(",")
    models_dir = getattr(args, "models_dir", None)

    resolved_models: dict[str, Path] = {
        mk: verify_model_file(mk, models_dir=models_dir)
        for mk in model_keys
    }

    out_path = Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)

    task_rev = hashlib.sha256((Path(__file__).parent / "tasks.py").read_bytes()).hexdigest()

    with out_path.open("a" if args.resume else "w", encoding="utf8") as out_f:
        for mk in model_keys:
            mspec = MODELS[mk]
            model_path = resolved_models[mk]
            upstream_port = _free_port()
            llama_env = os.environ.copy()
            llama_env["LD_LIBRARY_PATH"] = f"{LIBGOMP_DIR}:{CACHE / 'llama-b13521'}"
            cmd = [str(LLAMA_BIN), "-m", str(model_path), "--alias", mspec["id"], "--host", "127.0.0.1", "--port", str(upstream_port), *LLAMA_FLAGS]
            server = subprocess.Popen(cmd, env=llama_env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            proxy = RecordingProxy(upstream_port, max_turns=args.max_turns, max_tokens=args.max_tokens, seed=0, cache_prompt=args.cache_prompt)
            proxy.start()
            try:
                _wait_ready(upstream_port, server)
                server_rss_idle = _read_rss_kb(server.pid)
                print(f"[model={mk}] ready, server_rss_kb={server_rss_idle}", flush=True)

                for rep in range(args.repeats):
                    pairs = shuffle_pairs(task_ids, harnesses, rep, mk)
                    for task_id, harness in pairs:
                        spec = TASKS[task_id]
                        proxy.state.reset(args.max_turns, args.max_tokens, rep)
                        with tempfile.TemporaryDirectory(prefix="whim2-") as td:
                            root = Path(td)
                            workdir = root / "work"
                            cfgdir = root / "cfg"
                            workdir.mkdir()
                            cfgdir.mkdir()
                            materialize(task_id, workdir)

                            t0 = time.monotonic()
                            stderr_snippet = ""
                            if harness == "minimal":
                                ans, rc, rss_kb, rstatus = run_minimal(
                                    proxy.port, mspec["id"], workdir, spec["prompt"], args.max_turns, args.timeout
                                )
                            elif harness == "pi":
                                ans, rc, rss_kb, rstatus, stderr_snippet = run_pi(
                                    proxy.port, mspec["id"], workdir, spec["prompt"], cfgdir, args.timeout
                                )
                            elif harness == "opencode":
                                ans, rc, rss_kb, rstatus, stderr_snippet = run_opencode(
                                    proxy.port, mspec["id"], workdir, spec["prompt"], cfgdir, args.timeout
                                )
                            elif harness == "loop":
                                ans, rc, rss_kb, rstatus, stderr_snippet = run_loop(
                                    proxy.port, mspec["id"], workdir, spec["prompt"], cfgdir, args.timeout
                                )
                            else:
                                raise ValueError(f"Unknown harness: {harness}")
                            wall_ms = (time.monotonic() - t0) * 1000

                            passed, vdetail = spec["verify"](workdir, ans)

                        turns = list(proxy.state.turns)
                        tool_stats = _analyze_tool_calls(turns)
                        verdict = _classify_failure(passed, rstatus, proxy.state.turn_limit_hit, turns, rc, vdetail)
                        in_toks = [t["input_tokens"] for t in turns if t.get("input_tokens") is not None]
                        out_toks = [t["output_tokens"] for t in turns if t.get("output_tokens") is not None]

                        row = {
                            "schema_version": 2,
                            "run_id": uuid.uuid4().hex,
                            "model_key": mk,
                            "model_id": mspec["id"],
                            "model_sha256": mspec["sha256"],
                            "harness": harness,
                            "harness_version": HARNESS_VERSIONS[harness],
                            "task_id": task_id,
                            "category": spec["category"],
                            "task_revision": task_rev,
                            "repeat": rep,
                            "verdict": verdict,
                            "passed": passed,
                            "verify_detail": vdetail,
                            "exit_code": rc,
                            "run_status": rstatus,
                            "turn_limit_hit": proxy.state.turn_limit_hit,
                            "wall_ms": round(wall_ms, 2),
                            "model_ms": round(sum(t.get("ms", 0) for t in turns), 2),
                            "turns_count": len(turns),
                            "input_tokens_total": sum(in_toks) if in_toks else None,
                            "output_tokens_total": sum(out_toks) if out_toks else None,
                            "total_tokens": (sum(in_toks) + sum(out_toks)) if (in_toks or out_toks) else None,
                            "first_turn_input_tokens": in_toks[0] if in_toks else None,
                            "peak_turn_input_tokens": max(in_toks) if in_toks else None,
                            "context_growth_tokens": (max(in_toks) - min(in_toks)) if len(in_toks) >= 2 else 0,
                            "cache_prompt": args.cache_prompt,
                            "cache_n_total": sum(t["cache_n"] for t in turns if t.get("cache_n") is not None) if any(t.get("cache_n") is not None for t in turns) else None,
                            "harness_peak_rss_kb": rss_kb,
                            "server_peak_rss_kb": _read_rss_kb(server.pid),
                            "tools": tool_stats,
                            "final_answer_preview": (ans or "")[:200],
                            "stderr_preview": stderr_snippet,
                            "proxy_errors": list(proxy.state.errors),
                            "turns": turns,
                        }
                        out_f.write(json.dumps(row) + "\n")
                        out_f.flush()
                        print(
                            f"{mk:4s} {harness:8s} {task_id:11s} r{rep} -> {verdict:16s} "
                            f"turns={len(turns)} tok={row['total_tokens']} wall={wall_ms/1000:.1f}s "
                            f"rss={rss_kb}KB rep_reads={tool_stats['repeated_reads']}",
                            flush=True,
                        )
            finally:
                proxy.stop()
                server.kill()
                server.wait()


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--models", default="1.7b,4b")
    p.add_argument("--harnesses", default="minimal,pi,opencode,loop")
    p.add_argument("--tasks", default="all")
    p.add_argument("--repeats", type=int, default=1)
    p.add_argument("--max-turns", type=int, default=8)
    p.add_argument("--max-tokens", type=int, default=512)
    p.add_argument("--timeout", type=int, default=120)
    p.add_argument("--models-dir", type=Path, default=None, help="Directory containing GGUF model files (overrides WHIM_MODELS_DIR, ~/.cache/whim2/models, and .pilot/)")
    p.add_argument("--output", required=True)
    p.add_argument("--cache-prompt", action="store_true")
    p.add_argument("--resume", action="store_true")
    run_benchmark(p.parse_args())


if __name__ == "__main__":
    main()
