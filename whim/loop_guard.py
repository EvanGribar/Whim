"""Deterministic detection and recovery for repeated unsuccessful agent actions."""

from __future__ import annotations

import hashlib
import json
import re
from dataclasses import dataclass, field
from typing import Any

from .tools import ERR_EMPTY_SEARCH, ToolOutput

_SEARCH_CMD_RE = re.compile(r"\b(grep|rg|ripgrep|find|ack|ag|git\s+grep|findstr|select-string)\b", re.IGNORECASE)


def canonical_fingerprint(tool_name: str, args: dict[str, Any]) -> str:
    """Compute a stable SHA-256 fingerprint for a tool invocation."""
    normalized: dict[str, Any] = {}
    for k in sorted(args.keys()):
        v = args[k]
        if tool_name == "exec" and k == "cmd" and isinstance(v, str):
            v = " ".join(v.strip().split())
        normalized[k] = v
    payload = json.dumps({"tool": tool_name, "args": normalized}, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(payload.encode("utf-8")).hexdigest()[:16]


def is_search_action(tool_name: str, args: dict[str, Any]) -> bool:
    if tool_name == "find":
        return True
    if tool_name == "exec":
        cmd = args.get("cmd", "")
        return isinstance(cmd, str) and bool(_SEARCH_CMD_RE.search(cmd))
    return False


def _is_low_yield_search(tool_name: str, args: dict[str, Any], out: ToolOutput) -> bool:
    if not is_search_action(tool_name, args):
        return False
    if out.error_class == ERR_EMPTY_SEARCH:
        return True
    if not out.ok:
        return True
    body = out.text.strip()
    if body.startswith("exit 0") and ("(no output)" in body or len(body.splitlines()) <= 1):
        return True
    return False


def _hint_for(tool_name: str, error_class: str) -> str:
    if tool_name == "edit":
        return "Read the target line range with `read` to copy the exact existing text before retrying `edit`."
    if tool_name == "read":
        return "Use `find` with a glob to confirm the actual path instead of guessing."
    if tool_name == "find":
        return "Broaden the pattern, drop `glob`, or list the top-level directory with `read` path='.'."
    if tool_name == "exec":
        if error_class == "exec_timeout":
            return "Run a narrower command or inspect the script before re-running."
        return "Read the failing output carefully and fix the underlying file or command before re-running."
    return "Change your arguments or strategy before retrying."


@dataclass(frozen=True)
class GuardDecision:
    action: str  # "allow" | "nudge" | "block" | "stop"
    reason: str = ""
    hint: str = ""
    fingerprint: str = ""


@dataclass
class _Record:
    tool: str
    fp: str
    ok: bool
    error_class: str
    out_hash: str
    low_yield_search: bool


class LoopGuard:
    """Tracks tool execution history to catch loops deterministically (zero LLM cost).

    Policies:
    - Identical failed call repeated:
      * 2nd attempt (pre_check sees 1 prior failure): allow with nudge after, OR block on 3rd.
      * Actually: allow 1st failure normally; if the model invokes the *exact same* call
        after it already failed:
        - repeat #1: allow OR block? Wait: blocking immediately on an identical failed
          call *saves an entire wasted execution* while letting the model adapt on the
          very next turn! We only block on identical repeat if the workspace wasn't mutated
          since that failure (`_mutation_epoch` unchanged).
    - Low-yield search streak (`find` or grep/find `exec` with 0 hits/error):
      * At `search_streak_nudge` consecutive low-yield searches: append a crisp nudge.
      * At `search_streak_stop`: stop cleanly with `reason="search_streak"`.
    - Global consecutive error streak:
      * At `max_consecutive_errors`: stop cleanly.
    """

    def __init__(
        self,
        *,
        max_identical_repeats: int = 2,
        search_streak_nudge: int = 3,
        search_streak_stop: int = 5,
        max_consecutive_errors: int = 6,
    ) -> None:
        self.max_identical_repeats = max_identical_repeats
        self.search_streak_nudge = search_streak_nudge
        self.search_streak_stop = search_streak_stop
        self.max_consecutive_errors = max_consecutive_errors
        self._history: list[_Record] = []
        # Map fingerprint -> (epoch when failed, count at that epoch)
        self._failed_at: dict[str, tuple[int, int]] = {}
        self._epoch: int = 0
        self._search_streak: int = 0
        self._error_streak: int = 0
        self.interventions: int = 0

    def _is_mutating(self, tool_name: str, ok: bool) -> bool:
        return ok and tool_name in ("write", "edit", "exec")

    def pre_check(self, tool_name: str, args: dict[str, Any]) -> GuardDecision:
        """Check BEFORE executing a tool whether it is a deterministic repeat loop."""
        fp = canonical_fingerprint(tool_name, args)
        prior = self._failed_at.get(fp)
        if prior is not None:
            fail_epoch, fail_count = prior
            # Only block if no mutating tool succeeded since the last failure of this exact call.
            if fail_epoch == self._epoch:
                if fail_count >= self.max_identical_repeats:
                    self.interventions += 1
                    return GuardDecision(
                        action="stop",
                        reason=f"repeated_failure:{tool_name} ({fail_count + 1}x unchanged)",
                        hint=_hint_for(tool_name, ""),
                        fingerprint=fp,
                    )
                self.interventions += 1
                return GuardDecision(
                    action="block",
                    reason=f"identical failed `{tool_name}` call blocked (no file changes since last failure)",
                    hint=_hint_for(tool_name, ""),
                    fingerprint=fp,
                )
        return GuardDecision(action="allow", fingerprint=fp)

    def record(self, tool_name: str, args: dict[str, Any], out: ToolOutput) -> GuardDecision:
        """Record a completed tool call and return any post-execution nudge/stop."""
        fp = canonical_fingerprint(tool_name, args)
        out_hash = hashlib.sha256(out.text.encode("utf-8", errors="replace")).hexdigest()[:12]
        low_yield = _is_low_yield_search(tool_name, args, out)

        rec = _Record(
            tool=tool_name,
            fp=fp,
            ok=out.ok,
            error_class=out.error_class,
            out_hash=out_hash,
            low_yield_search=low_yield,
        )
        self._history.append(rec)

        if out.ok:
            self._error_streak = 0
            if self._is_mutating(tool_name, True):
                # State may have changed, so advance epoch (clears stale blocks).
                self._epoch += 1
                self._failed_at.pop(fp, None)
        else:
            self._error_streak += 1
            prev_epoch, prev_count = self._failed_at.get(fp, (self._epoch, 0))
            if prev_epoch == self._epoch:
                self._failed_at[fp] = (self._epoch, prev_count + 1)
            else:
                self._failed_at[fp] = (self._epoch, 1)

        if low_yield:
            self._search_streak += 1
        elif tool_name in ("read", "edit", "write") and out.ok:
            self._search_streak = 0
        elif is_search_action(tool_name, args) and out.ok:
            self._search_streak = 0

        if self._error_streak >= self.max_consecutive_errors:
            self.interventions += 1
            return GuardDecision(
                action="stop",
                reason=f"error_streak ({self._error_streak} consecutive failures)",
                hint="Inspect the workspace state manually before retrying.",
                fingerprint=fp,
            )

        if self._search_streak >= self.search_streak_stop:
            self.interventions += 1
            return GuardDecision(
                action="stop",
                reason=f"search_streak ({self._search_streak} consecutive low-yield searches)",
                hint=_hint_for("find", ERR_EMPTY_SEARCH),
                fingerprint=fp,
            )

        if self._search_streak >= self.search_streak_nudge:
            self.interventions += 1
            return GuardDecision(
                action="nudge",
                reason=f"{self._search_streak} consecutive searches returned no useful matches",
                hint="Stop varying grep/find terms. List directories with `read` path='.' or check filenames directly.",
                fingerprint=fp,
            )

        return GuardDecision(action="allow", fingerprint=fp)

    def format_notice(self, decision: GuardDecision) -> str:
        parts = [f"[whim:{decision.action}] {decision.reason}"]
        if decision.hint:
            parts.append(f"Next: {decision.hint}")
        return "\n".join(parts)
