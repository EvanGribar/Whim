"""Time fresh Whim processes with a loopback model stub and one fake MCP server."""

import argparse
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import random
from statistics import median
import subprocess
import tempfile
import threading
from time import perf_counter


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append(request)
        messages = request["messages"]
        step = sum(m["role"] == "tool" for m in messages)
        calls = [("load_tools", {"names": ["mcp__demo__echo"]}),
                 ("mcp__demo__echo", {"text": "hello"})]
        if self.server.use_tool and step < len(calls):
            name, args = calls[step]
            message = {"content": None, "tool_calls": [{
                "type": "function", "id": str(step),
                "function": {"name": name, "arguments": json.dumps(args)},
            }]}
            finish = "tool_calls"
        else:
            message, finish = {"content": "done"}, "stop"
        body = json.dumps({"choices": [{"message": message, "finish_reason": finish}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def measure(model, root, binary, server, mode, use_tool):
    entry = {"command": str(server), "args": ["--delay-start-ms", "75"], "tools": ["echo"]}
    if mode == "deferred":
        entry["defer"] = True
    config = root / "config.json"
    no_server = mode in ("none", "persist")
    config.write_text(json.dumps({"mcp_servers": {} if no_server else {"demo": entry}}))
    env = {k: v for k, v in os.environ.items() if not k.startswith("WHIM_")}
    env["WHIM_CONFIG"] = str(config)
    model.use_tool, model.requests = use_tool, []
    cmd = [binary, "run", "--base-url", f"http://127.0.0.1:{model.server_port}/v1",
           "--no-stream", "--no-persist", "--no-instructions", "--mcp", "allow", "--json", "test"]
    if mode == "persist":
        cmd.remove("--no-persist")
        cmd.remove("--no-instructions")
    start = perf_counter()
    result = subprocess.run(cmd, cwd=root, env=env, stdin=subprocess.DEVNULL,
                            capture_output=True, timeout=15)
    elapsed = (perf_counter() - start) * 1000
    if result.returncode or json.loads(result.stdout)["final_answer"] != "done":
        raise RuntimeError(result.stderr + result.stdout)
    if use_tool and model.requests[-1]["messages"][-1]["content"] != "echo: hello":
        raise RuntimeError("MCP call failed")
    schema = json.dumps(model.requests[0]["tools"], separators=(",", ":"))
    if ("mcp__demo__echo" in schema) == no_server:
        raise RuntimeError("Unexpected catalog")
    if no_server:
        prompt = model.requests[0]["messages"], schema
        if getattr(model, "baseline_prompt", prompt) != prompt:
            raise RuntimeError("Default prompt or schema changed")
        model.baseline_prompt = prompt
    return elapsed, len(schema.encode())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("whim", type=Path)
    parser.add_argument("server", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--runs", type=int, default=15)
    parser.add_argument("--defaults-only", action="store_true", help="compare default prompts and startup with and without persistence")
    parser.add_argument("--files", type=int, default=0, help="extra files for workspace verification")
    args = parser.parse_args()
    cases = [(args.whim, mode, used) for mode in ("none", "normal", "deferred")
             for used in (False, True) if not used or mode != "none"]
    if args.baseline:
        cases.extend((args.baseline, mode, used) for mode, used in
                     [("none", False), ("normal", False), ("normal", True)])
    if args.defaults_only:
        cases = [(binary, mode, False) for binary in (args.whim, args.baseline)
                 if binary for mode in ("none", "persist")]
    samples = {case: [] for case in cases}
    rng = random.Random(42)
    with tempfile.TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Model) as model:
        for index in range(args.files):
            (Path(tmp) / f"file-{index}.txt").write_text("test")
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            for i in range(args.runs + 1):
                rng.shuffle(cases)
                for case in cases:
                    binary, mode, used = case
                    sample = measure(model, Path(tmp), binary.resolve(), args.server.resolve(), mode, used)
                    if i:  # discard one warmup per case
                        samples[case].append(sample)
        finally:
            model.shutdown()
    for (binary, mode, used), values in samples.items():
        times, sizes = zip(*values)
        print(binary.name, mode, "used" if used else "idle",
              f"{median(times):.2f} ms median, {median(sizes)} schema bytes")


if __name__ == "__main__":
    main()
