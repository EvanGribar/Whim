"""Tests for append-only event log, crash recovery summary, and HTTP provider."""

from __future__ import annotations

import json
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import Any

from whim.events import EventLog, load_events, summarize_events
from whim.provider import OpenAICompatProvider


class TestEventsAndProvider(unittest.TestCase):
    def test_event_log_and_crash_recovery_detection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.jsonl"
            log = EventLog(path, session_id="s-test")
            log.emit("turn_start", turn=1)
            log.emit("llm_response", turn=1, prompt_tokens=100, completion_tokens=20, cache_n=40, prompt_n=60)
            log.emit("tool_start", turn=1, call_id="c1", tool="read")
            log.emit("tool_result", turn=1, call_id="c1", tool="read", ok=True)
            # Simulate crash during c2 (no tool_result, no session_end)
            log.emit("tool_start", turn=1, call_id="c2", tool="exec")

            events = load_events(path)
            summary = summarize_events(events)
            self.assertEqual(summary.session_id, "s-test")
            self.assertEqual(summary.turns, 1)
            self.assertEqual(summary.tool_calls, 2)
            self.assertEqual(summary.prompt_tokens, 100)
            self.assertEqual(summary.cache_n, 40)
            self.assertEqual(summary.in_flight_tools, ["exec"])
            self.assertEqual(summary.final_status, "incomplete")

    def test_openai_compat_provider_roundtrip_and_single_call(self) -> None:
        received: list[dict[str, Any]] = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length).decode("utf-8"))
                received.append(body)
                resp = {
                    "choices": [
                        {
                            "finish_reason": "tool_calls",
                            "message": {
                                "role": "assistant",
                                "content": None,
                                "tool_calls": [
                                    {
                                        "id": "call_1",
                                        "type": "function",
                                        "function": {"name": "read", "arguments": '{"path":"a.py"}'},
                                    }
                                ],
                            },
                        }
                    ],
                    "usage": {"prompt_tokens": 120, "completion_tokens": 15},
                    "timings": {"cache_n": 80, "prompt_n": 40},
                }
                raw = json.dumps(resp).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def log_message(self, fmt: str, *args: object) -> None:
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            provider = OpenAICompatProvider(base_url=f"http://127.0.0.1:{port}/v1", model="qwen3-4b")
            res = provider.complete([{"role": "user", "content": "hi"}], [{"type": "function", "function": {"name": "read"}}])
            self.assertEqual(len(received), 1)
            self.assertTrue(received[0].get("cache_prompt"))
            self.assertEqual(len(res.tool_calls), 1)
            self.assertEqual(res.tool_calls[0].name, "read")
            self.assertEqual(res.tool_calls[0].arguments, {"path": "a.py"})
            self.assertEqual(res.usage.cache_n, 80)
            self.assertEqual(res.usage.prompt_n, 40)
        finally:
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    unittest.main()
