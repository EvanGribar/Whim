"""Loopback recording HTTP proxy for OpenAI-compatible llama-server.

Intercepts /v1/chat/completions (streaming SSE and non-streaming JSON),
enforces shared inference settings (temperature, seed, cache_prompt, max_tokens),
enforces a hard per-attempt turn budget, and records exact per-turn usage,
prompt overhead, tool calls, and assistant outputs.
"""
from __future__ import annotations

import http.client
import http.server
import json
import threading
import time
from typing import Any


class RecordingState:
    def __init__(self, upstream_port: int, max_turns: int, max_tokens: int, seed: int, cache_prompt: bool = False):
        self.upstream_port = upstream_port
        self.max_turns = max_turns
        self.max_tokens = max_tokens
        self.seed = seed
        self.cache_prompt = cache_prompt
        # Stage 2 used greedy decoding; Stage 3 sets this for repeated sampled attempts.
        self.temperature = 0.0
        self.lock = threading.Lock()
        self.turns: list[dict[str, Any]] = []
        self.turn_limit_hit = False
        self.errors: list[str] = []

    def reset(self, max_turns: int, max_tokens: int, seed: int) -> None:
        with self.lock:
            self.max_turns = max_turns
            self.max_tokens = max_tokens
            self.seed = seed
            self.turns = []
            self.turn_limit_hit = False
            self.errors = []


def _extract_system_chars(messages: list[dict[str, Any]]) -> int:
    total = 0
    for m in messages:
        if m.get("role") in ("system", "developer"):
            c = m.get("content")
            if isinstance(c, str):
                total += len(c)
            elif isinstance(c, list):
                total += sum(len(str(p.get("text", ""))) for p in c if isinstance(p, dict))
    return total


def _make_handler(state: RecordingState):
    class ProxyHandler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args: Any) -> None:
            return

        def _send_json(self, code: int, obj: Any) -> None:
            raw = json.dumps(obj).encode("utf8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self) -> None:
            conn = http.client.HTTPConnection("127.0.0.1", state.upstream_port, timeout=30)
            try:
                conn.request("GET", self.path)
                resp = conn.getresponse()
                data = resp.read()
                self.send_response(resp.status)
                for k, v in resp.getheaders():
                    if k.lower() not in ("transfer-encoding", "connection", "content-length"):
                        self.send_header(k, v)
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(data)
            finally:
                conn.close()

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length") or "0")
            body_bytes = self.rfile.read(length) if length else b"{}"
            if not self.path.rstrip("/").endswith("/chat/completions"):
                self._forward_raw(body_bytes)
                return

            try:
                payload = json.loads(body_bytes.decode("utf8"))
            except Exception as exc:
                self._send_json(400, {"error": {"message": f"bad json: {exc}"}})
                return

            with state.lock:
                turn_idx = len(state.turns)
                if turn_idx >= state.max_turns:
                    state.turn_limit_hit = True
                    self._send_json(
                        429,
                        {"error": {"message": "whim_turn_limit_exceeded", "type": "rate_limit_error"}},
                    )
                    return

            messages = payload.get("messages") or []
            tools = payload.get("tools") or []
            req_max_tokens = payload.get("max_tokens") or payload.get("max_completion_tokens")
            stream = bool(payload.get("stream"))

            # Enforce identical inference parameters across harnesses.
            payload["temperature"] = state.temperature
            payload["seed"] = state.seed
            payload["cache_prompt"] = state.cache_prompt
            payload["max_tokens"] = state.max_tokens
            payload.pop("max_completion_tokens", None)
            if stream:
                so = payload.get("stream_options") or {}
                so["include_usage"] = True
                payload["stream_options"] = so

            meta = {
                "turn": turn_idx,
                "stream": stream,
                "req_max_tokens": req_max_tokens,
                "system_chars": _extract_system_chars(messages),
                "message_count": len(messages),
                "tool_count": len(tools),
                "tools_chars": len(json.dumps(tools)) if tools else 0,
            }

            t0 = time.monotonic()
            out_bytes = json.dumps(payload).encode("utf8")
            conn = http.client.HTTPConnection("127.0.0.1", state.upstream_port, timeout=180)
            try:
                conn.request(
                    "POST",
                    self.path,
                    body=out_bytes,
                    headers={"Content-Type": "application/json", "Content-Length": str(len(out_bytes))},
                )
                resp = conn.getresponse()
                if stream and resp.status == 200:
                    self._handle_stream(resp, meta, t0)
                else:
                    raw = resp.read()
                    ms = (time.monotonic() - t0) * 1000
                    self._record_non_stream(resp.status, raw, meta, ms)
                    self.send_response(resp.status)
                    self.send_header("Content-Type", resp.getheader("Content-Type") or "application/json")
                    self.send_header("Content-Length", str(len(raw)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(raw)
            except Exception as exc:
                with state.lock:
                    state.errors.append(f"turn {turn_idx}: {type(exc).__name__}: {exc}")
                try:
                    self._send_json(502, {"error": {"message": str(exc)}})
                except Exception:
                    pass
            finally:
                conn.close()

        def _forward_raw(self, body_bytes: bytes) -> None:
            conn = http.client.HTTPConnection("127.0.0.1", state.upstream_port, timeout=60)
            try:
                conn.request(
                    "POST",
                    self.path,
                    body=body_bytes,
                    headers={"Content-Type": "application/json", "Content-Length": str(len(body_bytes))},
                )
                resp = conn.getresponse()
                data = resp.read()
                self.send_response(resp.status)
                self.send_header("Content-Type", resp.getheader("Content-Type") or "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(data)
            finally:
                conn.close()

        def _record_non_stream(self, status: int, raw: bytes, meta: dict[str, Any], ms: float) -> None:
            rec = {**meta, "http_status": status, "ms": ms}
            if status == 200:
                try:
                    data = json.loads(raw.decode("utf8"))
                    usage = data.get("usage") or {}
                    timings = data.get("timings") or {}
                    choice = (data.get("choices") or [{}])[0]
                    msg = choice.get("message") or {}
                    tcs = msg.get("tool_calls") or []
                    rec.update(
                        {
                            "input_tokens": usage.get("prompt_tokens"),
                            "output_tokens": usage.get("completion_tokens"),
                            "cache_n": timings.get("cache_n"),
                            "prompt_n": timings.get("prompt_n"),
                            "predicted_n": timings.get("predicted_n"),
                            "finish_reason": choice.get("finish_reason"),
                            "content": (msg.get("content") or "")[:500],
                            "tool_calls": [
                                {
                                    "name": tc.get("function", {}).get("name"),
                                    "arguments": (tc.get("function", {}).get("arguments") or "")[:500],
                                }
                                for tc in tcs
                            ],
                        }
                    )
                except Exception as exc:
                    rec["parse_error"] = str(exc)
            with state.lock:
                state.turns.append(rec)

        def _handle_stream(self, resp: http.client.HTTPResponse, meta: dict[str, Any], t0: float) -> None:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Connection", "close")
            self.end_headers()

            content_parts: list[str] = []
            tc_map: dict[int, dict[str, str]] = {}
            finish_reason = None
            usage: dict[str, Any] = {}
            timings: dict[str, Any] = {}
            client_alive = True

            while True:
                line = resp.readline()
                if not line:
                    break
                if client_alive:
                    try:
                        self.wfile.write(line)
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        client_alive = False
                if line.startswith(b"data: "):
                    data_str = line[6:].strip()
                    if data_str == b"[DONE]":
                        continue
                    try:
                        evt = json.loads(data_str.decode("utf8"))
                    except Exception:
                        continue
                    if evt.get("usage"):
                        usage = evt["usage"]
                    if evt.get("timings"):
                        timings = evt["timings"]
                    for ch in evt.get("choices") or []:
                        if ch.get("finish_reason"):
                            finish_reason = ch["finish_reason"]
                        delta = ch.get("delta") or {}
                        if delta.get("content"):
                            content_parts.append(delta["content"])
                        for tc in delta.get("tool_calls") or []:
                            idx = tc.get("index", 0)
                            slot = tc_map.setdefault(idx, {"name": "", "arguments": ""})
                            fn = tc.get("function") or {}
                            if fn.get("name"):
                                slot["name"] += fn["name"]
                            if fn.get("arguments"):
                                slot["arguments"] += fn["arguments"]

            ms = (time.monotonic() - t0) * 1000
            rec = {
                **meta,
                "http_status": 200,
                "ms": ms,
                "input_tokens": usage.get("prompt_tokens"),
                "output_tokens": usage.get("completion_tokens"),
                "cache_n": timings.get("cache_n"),
                "prompt_n": timings.get("prompt_n"),
                "predicted_n": timings.get("predicted_n"),
                "finish_reason": finish_reason,
                "content": "".join(content_parts)[:500],
                "tool_calls": [tc_map[k] for k in sorted(tc_map)],
            }
            with state.lock:
                state.turns.append(rec)

    return ProxyHandler


class RecordingProxy:
    def __init__(self, upstream_port: int, max_turns: int = 8, max_tokens: int = 512, seed: int = 0, cache_prompt: bool = False):
        self.state = RecordingState(upstream_port, max_turns, max_tokens, seed, cache_prompt=cache_prompt)
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _make_handler(self.state))
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def start(self) -> None:
        self.thread.start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()
