"""Whim agent coordinator: compact prompt, loop guard, observation spilling, events."""

from __future__ import annotations

import json
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from .context import ContextBudget, ObservationStore
from .events import EventLog
from .loop_guard import LoopGuard
from .provider import Provider, ProviderError
from .tools import ToolContext, ToolOutput, ToolRegistry, create_default_registry

SYSTEM_PROMPT = (
    "You are Whim, a local coding agent. "
    "Use tools to inspect, edit, and verify in the workspace before answering. "
    "Prefer exact minimal edits and check results. Be concise."
)


@dataclass
class AgentConfig:
    max_turns: int = 16
    context_budget: ContextBudget = field(default_factory=ContextBudget)
    inline_obs_limit: int = 3_600
    exec_timeout_s: float = 30.0
    persist_session: bool = True
    system_prompt: str = SYSTEM_PROMPT


@dataclass(frozen=True)
class AgentResult:
    status: str  # "completed" | "turn_limit" | "loop_detected" | "provider_error"
    final_answer: str
    turns: int
    tool_calls: int
    prompt_tokens: int
    completion_tokens: int
    cache_n: int
    prompt_n: int
    guard_interventions: int
    compactions: int
    wall_ms: int
    session_id: str
    events_path: Path | None
    stop_reason: str = ""


class Agent:
    """Single-threaded, zero-overhead coding agent loop."""

    def __init__(
        self,
        workspace: Path,
        provider: Provider,
        *,
        config: AgentConfig | None = None,
        registry: ToolRegistry | None = None,
        session_id: str | None = None,
    ) -> None:
        self.workspace = workspace.resolve()
        self.provider = provider
        self.config = config or AgentConfig()
        self.registry = registry or create_default_registry()

        whim_dir = self.workspace / ".whim"
        if self.config.persist_session:
            sid = session_id
            # Create event log path after generating ID.
            self.events = EventLog(session_id=sid)
            session_dir = whim_dir / "sessions" / self.events.session_id
            self.events.path = session_dir / "events.jsonl"
            session_dir.mkdir(parents=True, exist_ok=True)
            obs_dir: Path | None = session_dir / "obs"
        else:
            self.events = EventLog(path=None, session_id=session_id)
            obs_dir = None

        self.obs_store = ObservationStore(obs_dir, inline_limit=self.config.inline_obs_limit)
        self.guard = LoopGuard()
        self.tool_ctx = ToolContext(
            workspace=self.workspace,
            exec_timeout_s=self.config.exec_timeout_s,
            obs_reader=self.obs_store.read_range,
            registry=self.registry,
        )

    def run(self, task: str) -> AgentResult:
        t0 = time.monotonic()
        messages: list[dict[str, Any]] = [
            {"role": "system", "content": self.config.system_prompt},
            {"role": "user", "content": task},
        ]
        self.events.emit(
            "session_start",
            workspace=str(self.workspace),
            task=task,
            system_chars=len(self.config.system_prompt),
        )

        turns = 0
        tool_calls_total = 0
        prompt_tokens = 0
        completion_tokens = 0
        cache_n = 0
        prompt_n = 0
        compactions_total = 0
        final_answer = ""
        status = "turn_limit"
        stop_reason = "max_turns"

        for turn in range(1, self.config.max_turns + 1):
            turns = turn
            schemas = self.registry.active_schemas()
            compacted = self.config.context_budget.compact_in_place(messages, schemas)
            if compacted:
                compactions_total += compacted
                self.events.emit("compaction", turn=turn, count=compacted)

            self.events.emit("turn_start", turn=turn, active_tools=[s["function"]["name"] for s in schemas])
            try:
                resp = self.provider.complete(messages, schemas)
            except ProviderError as exc:
                status = "provider_error"
                stop_reason = str(exc)
                final_answer = f"Provider error: {exc}"
                self.events.emit("error", turn=turn, error=str(exc))
                break

            prompt_tokens += resp.usage.prompt_tokens
            completion_tokens += resp.usage.completion_tokens
            cache_n += resp.usage.cache_n
            prompt_n += resp.usage.prompt_n
            self.events.emit(
                "llm_response",
                turn=turn,
                prompt_tokens=resp.usage.prompt_tokens,
                completion_tokens=resp.usage.completion_tokens,
                cache_n=resp.usage.cache_n,
                prompt_n=resp.usage.prompt_n,
                tool_call_count=len(resp.tool_calls),
                content_preview=resp.content[:240],
            )

            if not resp.tool_calls:
                final_answer = resp.content.strip()
                status = "completed"
                stop_reason = resp.finish_reason
                break

            assistant_msg: dict[str, Any] = {
                "role": "assistant",
                "content": resp.content or None,
                "tool_calls": [
                    {
                        "id": tc.id,
                        "type": "function",
                        "function": {
                            "name": tc.name,
                            "arguments": tc.raw_arguments or json.dumps(tc.arguments, separators=(",", ":")),
                        },
                    }
                    for tc in resp.tool_calls
                ],
            }
            messages.append(assistant_msg)

            halt_reason: str | None = None
            for tc in resp.tool_calls:
                tool_calls_total += 1
                pre = self.guard.pre_check(tc.name, tc.arguments)
                if pre.action in ("block", "stop"):
                    notice = self.guard.format_notice(pre)
                    self.events.emit(
                        "loop_guard",
                        turn=turn,
                        phase="pre",
                        action=pre.action,
                        tool=tc.name,
                        reason=pre.reason,
                    )
                    messages.append(
                        {
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": notice,
                        }
                    )
                    if pre.action == "stop":
                        halt_reason = pre.reason
                        break
                    continue

                self.events.emit("tool_start", turn=turn, call_id=tc.id, tool=tc.name, args=tc.arguments)
                out: ToolOutput = self.registry.execute(self.tool_ctx, tc.name, tc.arguments)
                ctx_text, obs_id = self.obs_store.maybe_spill(tc.name, out.text)

                post = self.guard.record(tc.name, tc.arguments, out)
                if post.action in ("nudge", "stop"):
                    ctx_text = f"{ctx_text}\n{self.guard.format_notice(post)}"
                    self.events.emit(
                        "loop_guard",
                        turn=turn,
                        phase="post",
                        action=post.action,
                        tool=tc.name,
                        reason=post.reason,
                    )

                self.events.emit(
                    "tool_result",
                    turn=turn,
                    call_id=tc.id,
                    tool=tc.name,
                    ok=out.ok,
                    error_class=out.error_class,
                    exit_code=out.exit_code,
                    obs_id=obs_id,
                    chars=len(out.text),
                )
                messages.append(
                    {
                        "role": "tool",
                        "tool_call_id": tc.id,
                        "content": ctx_text,
                    }
                )
                if post.action == "stop":
                    halt_reason = post.reason
                    break

            if halt_reason is not None:
                status = "loop_detected"
                stop_reason = halt_reason
                final_answer = resp.content.strip() or f"Stopped due to loop guard: {halt_reason}"
                break

        wall_ms = int((time.monotonic() - t0) * 1000)
        self.events.emit(
            "session_end",
            status=status,
            reason=stop_reason,
            turns=turns,
            tool_calls=tool_calls_total,
            prompt_tokens=prompt_tokens,
            completion_tokens=completion_tokens,
            cache_n=cache_n,
            prompt_n=prompt_n,
            guard_interventions=self.guard.interventions,
            compactions=compactions_total,
            wall_ms=wall_ms,
        )
        return AgentResult(
            status=status,
            final_answer=final_answer,
            turns=turns,
            tool_calls=tool_calls_total,
            prompt_tokens=prompt_tokens,
            completion_tokens=completion_tokens,
            cache_n=cache_n,
            prompt_n=prompt_n,
            guard_interventions=self.guard.interventions,
            compactions=compactions_total,
            wall_ms=wall_ms,
            session_id=self.events.session_id,
            events_path=self.events.path,
            stop_reason=stop_reason,
        )
