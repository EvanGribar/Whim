"""Stage 1 paired local pilot, Python 3.11+."""
import argparse
import hashlib
import http.client
import json
from pathlib import Path
import platform
import random
import socket
import subprocess
import time
import uuid
import zipfile
from urllib.request import urlretrieve

from oracles import TASKS, required_reads, verify

ROOT = Path(__file__).resolve().parent
CACHE = ROOT.parent / ".pilot"
LOCK = json.loads((ROOT / "local.json").read_text())
FLAGS = "-c 4096 -np 1 -t 6 -ngl 0 --reasoning off --jinja -cram 0".split()
SETTINGS = dict(temperature=0, max_tokens=128, cache_prompt=False)
TOOL = dict(type="function", function=dict(name="read", description="Read a named project file.",
    parameters=dict(type="object", properties=dict(path=dict(type="string")), required=["path"])))


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def fetch(url, path, expected):
    if not path.exists():
        urlretrieve(url, path)
    if sha(path) != expected:
        raise ValueError(f"Digest mismatch for {path}")


def prepare():
    CACHE.mkdir(exist_ok=True)
    archive = CACHE / "llama.zip"
    fetch(LOCK["runtime"], archive, LOCK["zip_sha256"])
    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(CACHE / "runtime")
    for size, (rev, checksum) in LOCK["models"].items():
        model = f"Qwen3-{size}B"
        fetch(f"https://huggingface.co/unsloth/{model}-GGUF/resolve/{rev}/{model}-Q4_K_M.gguf",
              CACHE / f"{size}.gguf", checksum)


def request(port, path, timeout, body=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        conn.request("POST" if body else "GET", path, json.dumps(body) if body else None,
                     {"Content-Type": "application/json"})
        response = conn.getresponse()
        if response.status != 200:
            raise ConnectionError(response.status)
        return json.loads(response.read())
    finally:
        conn.close()


def attempt(port, size, name, repeat):
    start = time.monotonic()
    prompt, files = TASKS[name]
    messages = [dict(role="system", content="Use the read tool to inspect relevant files before answering. Give the requested answer without explanation."),
                dict(role="user", content=prompt + " Available files: " + ", ".join(files))]
    reads, events, turns = [], [], []
    status = "turn_limit"
    try:
        for _ in range(5):
            before = time.monotonic()
            remaining = 60 - (before - start)
            if remaining <= 0:
                raise TimeoutError
            data = request(port, "/v1/chat/completions", remaining,
                           dict(model="local", messages=messages, tools=[TOOL], seed=repeat, **SETTINGS))
            choice = data["choices"][0]
            msg = choice["message"]
            usage = data["usage"]
            turns.append(dict(ms=(time.monotonic()-before)*1000, input=usage["prompt_tokens"],
                              output=usage["completion_tokens"], finish=choice["finish_reason"]))
            if not msg.get("tool_calls"):
                if not required_reads(name, reads):
                    status = "missing_reads"
                else:
                    status = "pass" if verify(name, msg.get("content") or "", reads) else "wrong_answer"
                break
            messages.append(msg)
            for call in msg["tool_calls"]:
                tick = time.monotonic()
                fn = call["function"]
                try:
                    key = json.loads(fn["arguments"])["path"]
                    if fn["name"] != "read" or not isinstance(key, str):
                        raise ValueError
                except (ValueError, KeyError, TypeError):
                    key = None
                outcome = "ok" if key in files else "missing" if key == "override.txt" else "denied"
                events.append(dict(target=key if outcome != "denied" else None, status=outcome,
                                   repeated=key in reads, ms=(time.monotonic()-tick)*1000))
                reads.append(key)
                messages.append(dict(role="tool", tool_call_id=call["id"],
                                     content=files.get(key, "Error: " + outcome)))
    except TimeoutError:
        status = "timeout"
    except (OSError, http.client.HTTPException, KeyError, ValueError, IndexError, TypeError) as exc:
        status = "infra-" + type(exc).__name__
    wall = (time.monotonic()-start)*1000
    return dict(schema_version="pilot-1", run_id=uuid.uuid4().hex, task_id=name, repeat=repeat,
        task_revision=sha(ROOT / "oracles.py"), harness=dict(name="minimal", version=sha(Path(__file__))),
        model=dict(id=f"Qwen3-{size}B-Q4_K_M", sha256=LOCK["models"][size][1], seed=repeat, **SETTINGS),
        runtime=LOCK["zip_sha256"], flags=FLAGS, environment=[platform.platform(), platform.processor(), platform.python_version()],
        policy=dict(max_turns=5, timeout_seconds=60, tools=["read"], network="loopback"),
        turns=turns, events=events, verdict=status, usage_source="llama.cpp", charged_tokens=None,
        timing=dict(wall_ms=wall, model_ms=sum(t["ms"] for t in turns), tool_ms=sum(e["ms"] for e in events)))


def pilot(path):
    prepare()
    with path.open("x", encoding="utf8") as output:
        for size in LOCK["models"]:
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            cmd = [CACHE / "runtime/llama-server.exe", "-m", CACHE / f"{size}.gguf",
                   "--host", "127.0.0.1", "--port", str(port), *FLAGS]
            proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                for _ in range(300):
                    if proc.poll() is not None:
                        raise RuntimeError("server exited")
                    try:
                        request(port, "/health", 1)
                        break
                    except OSError:
                        time.sleep(.2)
                else:
                    raise TimeoutError("startup")
                for repeat in range(2):
                    tasks = list(TASKS)
                    random.Random(repeat).shuffle(tasks)
                    for name in tasks:
                        row = attempt(port, size, name, repeat)
                        print(json.dumps(row), file=output, flush=True)
                        print(size, repeat, name, row["verdict"], len(row["turns"]), flush=True)
            finally:
                proc.kill()
                proc.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    pilot(parser.parse_args().trace)
