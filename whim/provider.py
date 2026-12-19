"""Zero-dependency model provider adapters (local OpenAI-compatible + scripted mock)."""

from __future__ import annotations

import json
import os
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from typing import Any, Protocol


@dataclass(frozen=True)
class ToolCall:
    id: str
    name: str
    arguments: dict[str, Any]
    raw_arguments: str = ""


@dataclass(frozen=True)
class Usage:
    prompt_tokens: int = 0
    completion_tokens: int = 0
    cache_n: int = 0
    prompt_n: int = 0


@dataclass(frozen=True)
class ModelResponse:
    content: str
    tool_calls: list[ToolCall] = field(default_factory=list)
    usage: Usage = field(default_factory=Usage)
    finish_reason: str = "stop"


class ProviderError(RuntimeError):
    """Raised on HTTP, network, or malformed provider responses."""


class Provider(Protocol):
    def complete(
        self,
        messages: list[dict[str, Any]],
        tools: list[dict[str, Any]],
    ) -> ModelResponse:
        ...


def _parse_tool_args(raw: Any) -> tuple[dict[str, Any], str]:
    if isinstance(raw, dict):
        return raw, json.dumps(raw, separators=(",", ":"))
    if isinstance(raw, str):
        stripped = raw.strip()
        if not stripped:
            return {}, ""
        try:
            parsed = json.loads(stripped)
            if isinstance(parsed, dict):
                return parsed, stripped
        except json.JSONDecodeError:
            pass
        return {}, stripped
    return {}, str(raw)


class OpenAICompatProvider:
    """Adapter for llama-server, Ollama, LM Studio, vLLM, or BYO OpenAI-compatible APIs.

    Never makes auxiliary/background requests (e.g., title generation) and preserves
    llama.cpp `timings.cache_n` / `timings.prompt_n` when returned.
    """

    def __init__(
        self,
        *,
        base_url: str = "http://127.0.0.1:8080/v1",
        model: str = "local",
        api_key: str | None = None,
        temperature: float = 0.0,
        max_tokens: int = 1024,
        seed: int | None = 0,
        cache_prompt: bool | None = True,
        timeout_s: float = 180.0,
    ) -> None:
        self.base_url = base_url.rstrip("/")
        self.model = model
        self.api_key = api_key if api_key is not None else os.environ.get("OPENAI_API_KEY", "")
        self.temperature = temperature
        self.max_tokens = max_tokens
        self.seed = seed
        self.cache_prompt = cache_prompt
        self.timeout_s = timeout_s

    def complete(
        self,
        messages: list[dict[str, Any]],
        tools: list[dict[str, Any]],
    ) -> ModelResponse:
        payload: dict[str, Any] = {
            "model": self.model,
            "messages": messages,
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
            "stream": False,
        }
        if tools:
            payload["tools"] = tools
            payload["tool_choice"] = "auto"
        if self.seed is not None:
            payload["seed"] = self.seed
        if self.cache_prompt is not None:
            # llama-server honors cache_prompt; harmlessly ignored or optional on others.
            if "127.0.0.1" in self.base_url or "localhost" in self.base_url:
                payload["cache_prompt"] = self.cache_prompt

        url = f"{self.base_url}/chat/completions"
        data = json.dumps(payload, separators=(",", ":")).encode("utf-8")
        headers = {"Content-Type": "application/json"}
        if self.api_key:
            headers["Authorization"] = f"Bearer {self.api_key}"

        req = urllib.request.Request(url, data=data, headers=headers, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=self.timeout_s) as resp:
                body = json.loads(resp.read().decode("utf-8", errors="replace"))
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", errors="replace")[:500]
            raise ProviderError(f"HTTP {exc.code} from {url}: {detail}") from exc
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            raise ProviderError(f"connection failed to {url}: {exc}") from exc
        except json.JSONDecodeError as exc:
            raise ProviderError(f"invalid JSON from {url}: {exc}") from exc

        choices = body.get("choices") or []
        if not choices:
            raise ProviderError(f"empty choices from {url}")
        choice = choices[0]
        message = choice.get("message") or {}
        content = message.get("content") or ""
        if not isinstance(content, str):
            content = str(content)

        tool_calls: list[ToolCall] = []
        for idx, tc in enumerate(message.get("tool_calls") or []):
            fn = tc.get("function") or {}
            name = str(fn.get("name") or "")
            args, raw_args = _parse_tool_args(fn.get("arguments"))
            call_id = str(tc.get("id") or f"call_{idx}")
            if name:
                tool_calls.append(ToolCall(id=call_id, name=name, arguments=args, raw_arguments=raw_args))

        usage_raw = body.get("usage") or {}
        timings = body.get("timings") or {}
        usage = Usage(
            prompt_tokens=int(usage_raw.get("prompt_tokens") or 0),
            completion_tokens=int(usage_raw.get("completion_tokens") or 0),
            cache_n=int(timings.get("cache_n") or usage_raw.get("prompt_tokens_details", {}).get("cached_tokens") or 0),
            prompt_n=int(timings.get("prompt_n") or 0),
        )
        return ModelResponse(
            content=content,
            tool_calls=tool_calls,
            usage=usage,
            finish_reason=str(choice.get("finish_reason") or "stop"),
        )


class ScriptedProvider:
    """Deterministic fake provider for unit and integration testing."""

    def __init__(self, responses: list[ModelResponse]) -> None:
        self._responses = list(responses)
        self.calls: list[tuple[list[dict[str, Any]], list[dict[str, Any]]]] = []

    def complete(
        self,
        messages: list[dict[str, Any]],
        tools: list[dict[str, Any]],
    ) -> ModelResponse:
        # Deep-copy snapshots so later mutations (e.g., compaction) don't hide history.
        self.calls.append((json.loads(json.dumps(messages)), json.loads(json.dumps(tools))))
        if not self._responses:
            return ModelResponse(content="done")
        return self._responses.pop(0)
