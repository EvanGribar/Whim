"""Dynamic context budgeter, observation spilling store, and prefix-stable compaction."""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .tools import ERR_IO, ERR_NOT_FOUND, ToolOutput


def estimate_tokens(text: str) -> int:
    """Fast conservative token estimate (~4 chars/token)."""
    if not text:
        return 0
    return (len(text) + 3) // 4


def estimate_messages_tokens(messages: list[dict[str, Any]]) -> int:
    total = 0
    for msg in messages:
        total += 4  # per-message framing overhead
        content = msg.get("content")
        if isinstance(content, str):
            total += estimate_tokens(content)
        tool_calls = msg.get("tool_calls")
        if tool_calls:
            total += estimate_tokens(json.dumps(tool_calls, separators=(",", ":")))
    return total


def estimate_schemas_tokens(schemas: list[dict[str, Any]]) -> int:
    if not schemas:
        return 0
    return estimate_tokens(json.dumps(schemas, separators=(",", ":")))


class ObservationStore:
    """Persists large tool outputs to disk so context only carries bounded previews."""

    def __init__(self, root: Path | None = None, *, inline_limit: int = 3_600) -> None:
        self._root = root
        self.inline_limit = inline_limit
        self._counter = 0
        self._memory: dict[str, str] = {}

    def maybe_spill(self, tool_name: str, text: str) -> tuple[str, str | None]:
        """Return (context_text, obs_id_if_spilled)."""
        if len(text) <= self.inline_limit:
            return text, None

        self._counter += 1
        obs_id = f"obs_{self._counter:04d}"
        if self._root is not None:
            self._root.mkdir(parents=True, exist_ok=True)
            (self._root / f"{obs_id}.txt").write_text(text, encoding="utf-8", newline="\n")
        else:
            self._memory[obs_id] = text

        head_len = int(self.inline_limit * 0.65)
        tail_len = int(self.inline_limit * 0.25)
        omitted = len(text) - head_len - tail_len
        preview = (
            f"{text[:head_len].rstrip()}\n"
            f"...[{omitted} chars spilled -> {obs_id}; use load_tools(['read_obs']) then read_obs]...\n"
            f"{text[-tail_len:].lstrip()}"
        )
        return preview, obs_id

    def read_range(self, obs_id: str, start: int = 1, end: int = 200) -> ToolOutput:
        text: str | None = None
        if self._root is not None:
            path = self._root / f"{obs_id}.txt"
            if path.exists() and path.is_file():
                try:
                    text = path.read_text(encoding="utf-8", errors="replace")
                except OSError as exc:
                    return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_IO)
        elif obs_id in self._memory:
            text = self._memory[obs_id]

        if text is None:
            return ToolOutput(ok=False, text=f"error: observation not found: {obs_id}", error_class=ERR_NOT_FOUND)

        lines = text.splitlines()
        total = len(lines)
        s = max(1, start)
        e = min(total, max(s, end))
        numbered = "\n".join(f"{s + i}: {ln}" for i, ln in enumerate(lines[s - 1 : e]))
        return ToolOutput(ok=True, text=f"[{obs_id} L{s}-{e}/{total}]\n{numbered}")


@dataclass
class ContextBudget:
    max_tokens: int = 12_288
    compact_ratio: float = 0.85
    keep_recent_messages: int = 6

    def compact_in_place(
        self,
        messages: list[dict[str, Any]],
        schemas: list[dict[str, Any]],
    ) -> int:
        """Compact oldest tool observations if estimated tokens exceed threshold.

        Preserves:
        - message[0] (system prompt — keeps prefix stable)
        - message[1] (initial user task)
        - the most recent `keep_recent_messages` messages verbatim
        - any compact stub already created

        Returns the number of tool messages compacted.
        """
        threshold = int(self.max_tokens * self.compact_ratio)
        schema_tok = estimate_schemas_tokens(schemas)
        current = schema_tok + estimate_messages_tokens(messages)
        if current <= threshold:
            return 0

        # Protect system prompt, initial task, and recent tail.
        cutoff = max(2, len(messages) - self.keep_recent_messages)
        compacted = 0
        for idx in range(2, cutoff):
            if current <= threshold:
                break
            msg = messages[idx]
            if msg.get("role") != "tool":
                continue
            content = msg.get("content", "")
            if not isinstance(content, str) or len(content) <= 180 or content.startswith("[compacted]"):
                continue
            first_line = content.splitlines()[0][:120]
            stub = f"[compacted] {first_line} ({len(content)} chars omitted)"
            saved = estimate_tokens(content) - estimate_tokens(stub)
            msg["content"] = stub
            current -= max(0, saved)
            compacted += 1

        return compacted
