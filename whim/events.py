"""Append-only JSONL session event log with crash-recovery inspection."""

from __future__ import annotations

import json
import time
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import Any


def new_session_id() -> str:
    stamp = time.strftime("%Y%m%d-%H%M%S", time.localtime())
    return f"{stamp}-{uuid.uuid4().hex[:6]}"


class EventLog:
    """Writes immutable append-only JSONL events for a single Whim session."""

    def __init__(self, path: Path | None = None, *, session_id: str | None = None) -> None:
        self.session_id = session_id or new_session_id()
        self.path = path
        self._seq = 0
        self.events: list[dict[str, Any]] = []
        if self.path is not None:
            self.path.parent.mkdir(parents=True, exist_ok=True)

    def emit(self, event_type: str, **data: Any) -> dict[str, Any]:
        self._seq += 1
        rec: dict[str, Any] = {
            "seq": self._seq,
            "ts": round(time.time(), 3),
            "session": self.session_id,
            "type": event_type,
        }
        rec.update(data)
        self.events.append(rec)
        if self.path is not None:
            with self.path.open("a", encoding="utf-8", newline="\n") as fh:
                fh.write(json.dumps(rec, separators=(",", ":"), ensure_ascii=False) + "\n")
        return rec


@dataclass(frozen=True)
class SessionSummary:
    session_id: str
    event_count: int
    turns: int
    tool_calls: int
    prompt_tokens: int
    completion_tokens: int
    cache_n: int
    prompt_n: int
    guard_interventions: int
    compactions: int
    in_flight_tools: list[str]
    final_status: str


def load_events(path: Path) -> list[dict[str, Any]]:
    events: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            events.append(json.loads(line))
    return events


def summarize_events(events: list[dict[str, Any]]) -> SessionSummary:
    session_id = events[0].get("session", "unknown") if events else "unknown"
    turns = 0
    tool_calls = 0
    prompt_tokens = 0
    completion_tokens = 0
    cache_n = 0
    prompt_n = 0
    guard_interventions = 0
    compactions = 0
    started_tools: dict[str, str] = {}
    final_status = "incomplete"

    for ev in events:
        etype = ev.get("type")
        if etype == "turn_start":
            turns += 1
        elif etype == "llm_response":
            prompt_tokens += int(ev.get("prompt_tokens", 0) or 0)
            completion_tokens += int(ev.get("completion_tokens", 0) or 0)
            cache_n += int(ev.get("cache_n", 0) or 0)
            prompt_n += int(ev.get("prompt_n", 0) or 0)
        elif etype == "tool_start":
            tool_calls += 1
            call_id = str(ev.get("call_id", ev.get("seq")))
            started_tools[call_id] = str(ev.get("tool", "unknown"))
        elif etype == "tool_result":
            call_id = str(ev.get("call_id", ""))
            started_tools.pop(call_id, None)
        elif etype == "loop_guard":
            guard_interventions += 1
        elif etype == "compaction":
            compactions += int(ev.get("count", 0) or 0)
        elif etype == "session_end":
            final_status = str(ev.get("status", "unknown"))

    return SessionSummary(
        session_id=session_id,
        event_count=len(events),
        turns=turns,
        tool_calls=tool_calls,
        prompt_tokens=prompt_tokens,
        completion_tokens=completion_tokens,
        cache_n=cache_n,
        prompt_n=prompt_n,
        guard_interventions=guard_interventions,
        compactions=compactions,
        in_flight_tools=list(started_tools.values()),
        final_status=final_status,
    )
