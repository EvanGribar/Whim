"""Compact tool plane with structured recovery and progressive capability loading."""

from __future__ import annotations

import difflib
import fnmatch
import os
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable

from .sandbox import (
    IGNORED_DIRS,
    PathBoundaryError,
    rel_display,
    resolve_in_workspace,
    run_command,
)

# Error classes used deterministically by loop_guard and event logs.
ERR_NONE = ""
ERR_INVALID_ARGS = "invalid_args"
ERR_PATH_BOUNDARY = "path_boundary"
ERR_NOT_FOUND = "not_found"
ERR_IS_DIR = "is_dir"
ERR_EDIT_MISS = "edit_miss"
ERR_EDIT_AMBIGUOUS = "edit_ambiguous"
ERR_EXEC_FAIL = "exec_fail"
ERR_EXEC_TIMEOUT = "exec_timeout"
ERR_TOOL_UNKNOWN = "tool_unknown"
ERR_EMPTY_SEARCH = "empty_search"
ERR_IO = "io_error"


@dataclass(frozen=True)
class ToolOutput:
    ok: bool
    text: str
    error_class: str = ERR_NONE
    exit_code: int | None = None
    meta: dict[str, Any] = field(default_factory=dict)


@dataclass(frozen=True)
class ToolSpec:
    """Compact tool descriptor. Keep descriptions terse to minimize prompt tax."""

    name: str
    description: str
    parameters: dict[str, Any]
    handler: Callable[[ToolContext, dict[str, Any]], ToolOutput]
    read_only: bool = False
    core: bool = True

    def to_openai_schema(self) -> dict[str, Any]:
        return {
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters,
            },
        }


@dataclass
class ToolContext:
    workspace: Path
    exec_timeout_s: float = 30.0
    max_output_bytes: int = 32_768
    obs_reader: Callable[[str, int, int], ToolOutput] | None = None
    registry: "ToolRegistry | None" = None


class ToolRegistry:
    """Stores core (always-exposed) and optional (demand-loaded) tools."""

    def __init__(self) -> None:
        self._tools: dict[str, ToolSpec] = {}
        self._active: set[str] = set()

    def register(self, spec: ToolSpec) -> None:
        self._tools[spec.name] = spec
        if spec.core:
            self._active.add(spec.name)

    def activate(self, names: list[str]) -> tuple[list[str], list[str]]:
        activated: list[str] = []
        missing: list[str] = []
        for name in names:
            if name in self._tools:
                self._active.add(name)
                activated.append(name)
            else:
                missing.append(name)
        return activated, missing

    def get(self, name: str) -> ToolSpec | None:
        return self._tools.get(name)

    def active_specs(self) -> list[ToolSpec]:
        return [spec for name, spec in self._tools.items() if name in self._active]

    def inactive_specs(self) -> list[ToolSpec]:
        return [spec for name, spec in self._tools.items() if name not in self._active]

    def active_schemas(self) -> list[dict[str, Any]]:
        return [spec.to_openai_schema() for spec in self.active_specs()]

    def execute(self, ctx: ToolContext, name: str, args: dict[str, Any]) -> ToolOutput:
        spec = self._tools.get(name)
        if spec is None:
            avail = ", ".join(sorted(self._active))
            return ToolOutput(
                ok=False,
                text=f"error: unknown tool '{name}'. Available: {avail}",
                error_class=ERR_TOOL_UNKNOWN,
            )
        if not isinstance(args, dict):
            return ToolOutput(
                ok=False,
                text=f"error: arguments for '{name}' must be an object",
                error_class=ERR_INVALID_ARGS,
            )
        # Allow executing a known inactive tool directly while activating it for schema visibility.
        if name not in self._active:
            self._active.add(name)
        return spec.handler(ctx, args)


def _format_lines(lines: list[str], start_1idx: int) -> str:
    return "\n".join(f"{start_1idx + i}: {line}" for i, line in enumerate(lines))


def _suggest_siblings(workspace: Path, target: Path) -> str:
    parent = target.parent
    while not parent.exists() and parent != workspace.resolve():
        parent = parent.parent
    if not parent.exists():
        return ""
    try:
        entries = sorted(
            p.name + ("/" if p.is_dir() else "")
            for p in parent.iterdir()
            if p.name not in IGNORED_DIRS
        )[:15]
    except OSError:
        return ""
    if not entries:
        return ""
    rel_parent = rel_display(workspace, parent) or "."
    close = difflib.get_close_matches(target.name, [e.rstrip("/") for e in entries], n=3, cutoff=0.4)
    hint = f"in {rel_parent}: {', '.join(entries)}"
    if close:
        hint = f"closest: {', '.join(close)}; " + hint
    return hint


def _best_edit_match(content: str, old: str) -> tuple[int, str, float] | None:
    """Locate the closest line window in `content` matching `old`."""
    content_lines = content.splitlines()
    old_lines = old.splitlines()
    if not content_lines or not old_lines:
        return None
    window = max(1, len(old_lines))
    best_ratio = 0.0
    best_start = 0
    old_joined = "\n".join(line.strip() for line in old_lines)
    # Cap scan cost on very large files.
    max_start = max(0, len(content_lines) - window)
    step = 1 if max_start <= 2000 else max(1, max_start // 2000)
    for idx in range(0, max_start + 1, step):
        chunk = "\n".join(line.strip() for line in content_lines[idx : idx + window])
        ratio = difflib.SequenceMatcher(None, old_joined, chunk).ratio()
        if ratio > best_ratio:
            best_ratio = ratio
            best_start = idx
    if best_ratio < 0.35:
        return None
    pad_start = max(0, best_start - 2)
    pad_end = min(len(content_lines), best_start + window + 2)
    snippet = _format_lines(content_lines[pad_start:pad_end], pad_start + 1)
    return best_start + 1, snippet, best_ratio


def _handle_read(ctx: ToolContext, args: dict[str, Any]) -> ToolOutput:
    raw_path = args.get("path")
    if not isinstance(raw_path, str) or not raw_path.strip():
        return ToolOutput(ok=False, text="error: 'path' is required", error_class=ERR_INVALID_ARGS)

    try:
        target = resolve_in_workspace(ctx.workspace, raw_path, allow_missing=True)
    except PathBoundaryError as exc:
        return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_PATH_BOUNDARY)

    if not target.exists():
        hint = _suggest_siblings(ctx.workspace, target)
        msg = f"error: not found: {raw_path}"
        if hint:
            msg += f" ({hint})"
        return ToolOutput(ok=False, text=msg, error_class=ERR_NOT_FOUND)

    if target.is_dir():
        try:
            entries = sorted(
                p.name + ("/" if p.is_dir() else "")
                for p in target.iterdir()
                if p.name not in IGNORED_DIRS
            )
        except OSError as exc:
            return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_IO)
        rel = rel_display(ctx.workspace, target) or "."
        body = "\n".join(entries[:200]) if entries else "(empty)"
        if len(entries) > 200:
            body += f"\n...({len(entries) - 200} more)"
        return ToolOutput(ok=True, text=f"[{rel}/]\n{body}", meta={"path": rel, "is_dir": True})

    try:
        text = target.read_text(encoding="utf-8", errors="replace")
    except OSError as exc:
        return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_IO)

    lines = text.splitlines()
    total = len(lines)
    start = args.get("start")
    end = args.get("end")
    try:
        s_idx = max(1, int(start)) if start is not None else 1
        e_idx = min(total, int(end)) if end is not None else min(total, s_idx + 199)
    except (TypeError, ValueError):
        return ToolOutput(ok=False, text="error: 'start'/'end' must be integers", error_class=ERR_INVALID_ARGS)

    rel = rel_display(ctx.workspace, target)
    if total == 0:
        return ToolOutput(ok=True, text=f"[{rel}: empty]", meta={"path": rel, "lines": 0})

    selected = lines[s_idx - 1 : e_idx]
    header = f"[{rel} L{s_idx}-{min(e_idx, total)}/{total}]"
    body = _format_lines(selected, s_idx)
    if e_idx < total and end is None:
        body += f"\n...({total - e_idx} more lines; pass start={e_idx + 1})"
    return ToolOutput(ok=True, text=f"{header}\n{body}", meta={"path": rel, "start": s_idx, "end": e_idx})


def _handle_write(ctx: ToolContext, args: dict[str, Any]) -> ToolOutput:
    raw_path = args.get("path")
    content = args.get("content")
    if not isinstance(raw_path, str) or not raw_path.strip():
        return ToolOutput(ok=False, text="error: 'path' is required", error_class=ERR_INVALID_ARGS)
    if not isinstance(content, str):
        return ToolOutput(ok=False, text="error: 'content' must be a string", error_class=ERR_INVALID_ARGS)

    try:
        target = resolve_in_workspace(ctx.workspace, raw_path, allow_missing=True)
    except PathBoundaryError as exc:
        return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_PATH_BOUNDARY)

    if target.is_dir():
        return ToolOutput(ok=False, text=f"error: is a directory: {raw_path}", error_class=ERR_IS_DIR)

    try:
        target.parent.mkdir(parents=True, exist_ok=True)
        # Atomic replace via sibling temp file.
        tmp = target.with_name(f".{target.name}.whim.tmp")
        tmp.write_text(content, encoding="utf-8", newline="\n")
        os.replace(tmp, target)
    except OSError as exc:
        return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_IO)

    rel = rel_display(ctx.workspace, target)
    n_lines = len(content.splitlines())
    return ToolOutput(
        ok=True,
        text=f"wrote {rel} ({n_lines} lines, {len(content)} bytes)",
        meta={"path": rel, "bytes": len(content), "lines": n_lines},
    )


def _handle_edit(ctx: ToolContext, args: dict[str, Any]) -> ToolOutput:
    raw_path = args.get("path")
    old = args.get("old")
    new = args.get("new")
    if not isinstance(raw_path, str) or not raw_path.strip():
        return ToolOutput(ok=False, text="error: 'path' is required", error_class=ERR_INVALID_ARGS)
    if not isinstance(old, str) or not old:
        return ToolOutput(ok=False, text="error: non-empty 'old' string is required", error_class=ERR_INVALID_ARGS)
    if not isinstance(new, str):
        return ToolOutput(ok=False, text="error: 'new' must be a string", error_class=ERR_INVALID_ARGS)

    try:
        target = resolve_in_workspace(ctx.workspace, raw_path, allow_missing=True)
    except PathBoundaryError as exc:
        return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_PATH_BOUNDARY)

    if not target.exists():
        hint = _suggest_siblings(ctx.workspace, target)
        msg = f"error: not found: {raw_path}"
        if hint:
            msg += f" ({hint})"
        return ToolOutput(ok=False, text=msg, error_class=ERR_NOT_FOUND)
    if target.is_dir():
        return ToolOutput(ok=False, text=f"error: is a directory: {raw_path}", error_class=ERR_IS_DIR)

    try:
        original = target.read_text(encoding="utf-8", errors="replace")
    except OSError as exc:
        return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_IO)

    rel = rel_display(ctx.workspace, target)
    count = original.count(old)
    if count == 0:
        match = _best_edit_match(original, old)
        msg = f"error: 'old' not found in {rel}."
        if match is not None:
            line_no, snippet, ratio = match
            msg += (
                f" Closest region (~{int(ratio * 100)}% match) near L{line_no}:\n"
                f"{snippet}\n"
                "Check exact indentation/text and retry with a matching snippet."
            )
        else:
            msg += " Read the file to verify exact lines before retrying."
        return ToolOutput(ok=False, text=msg, error_class=ERR_EDIT_MISS, meta={"path": rel})

    if count > 1:
        positions = []
        idx = 0
        while len(positions) < 5:
            found = original.find(old, idx)
            if found == -1:
                break
            positions.append(original.count("\n", 0, found) + 1)
            idx = found + len(old)
        lines_str = ", ".join(f"L{n}" for n in positions)
        return ToolOutput(
            ok=False,
            text=f"error: 'old' matched {count} locations in {rel} ({lines_str}). Add surrounding context so it matches once.",
            error_class=ERR_EDIT_AMBIGUOUS,
            meta={"path": rel, "count": count},
        )

    updated = original.replace(old, new, 1)
    try:
        tmp = target.with_name(f".{target.name}.whim.tmp")
        tmp.write_text(updated, encoding="utf-8", newline="\n")
        os.replace(tmp, target)
    except OSError as exc:
        return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_IO)

    diff_lines = list(
        difflib.unified_diff(
            original.splitlines(),
            updated.splitlines(),
            fromfile=f"a/{rel}",
            tofile=f"b/{rel}",
            lineterm="",
            n=1,
        )
    )
    preview = "\n".join(diff_lines[:24])
    if len(diff_lines) > 24:
        preview += f"\n...({len(diff_lines) - 24} more diff lines)"
    return ToolOutput(ok=True, text=f"edited {rel}\n{preview}", meta={"path": rel})


def _walk_workspace(root: Path, base: Path) -> list[Path]:
    files: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames[:] = sorted(d for d in dirnames if d not in IGNORED_DIRS)
        dp = Path(dirpath)
        for fn in sorted(filenames):
            files.append(dp / fn)
    return files


def _handle_find(ctx: ToolContext, args: dict[str, Any]) -> ToolOutput:
    pattern = args.get("pattern")
    glob_pat = args.get("glob")
    raw_dir = args.get("path", ".")
    if not isinstance(raw_dir, str):
        return ToolOutput(ok=False, text="error: 'path' must be a string", error_class=ERR_INVALID_ARGS)
    if pattern is None and glob_pat is None:
        glob_pat = "*"

    try:
        base = resolve_in_workspace(ctx.workspace, raw_dir, allow_missing=True)
    except PathBoundaryError as exc:
        return ToolOutput(ok=False, text=f"error: {exc}", error_class=ERR_PATH_BOUNDARY)

    if not base.exists():
        hint = _suggest_siblings(ctx.workspace, base)
        return ToolOutput(ok=False, text=f"error: not found: {raw_dir} ({hint})", error_class=ERR_NOT_FOUND)

    files = [base] if base.is_file() else _walk_workspace(ctx.workspace, base)
    if isinstance(glob_pat, str) and glob_pat:
        files = [
            f for f in files
            if fnmatch.fnmatch(rel_display(ctx.workspace, f), glob_pat)
            or fnmatch.fnmatch(f.name, glob_pat)
        ]

    max_hits = 80
    if not isinstance(pattern, str) or not pattern:
        rels = [rel_display(ctx.workspace, f) for f in files]
        if not rels:
            top = sorted(
                p.name + ("/" if p.is_dir() else "")
                for p in ctx.workspace.iterdir()
                if p.name not in IGNORED_DIRS
            )[:12]
            return ToolOutput(
                ok=True,
                text=f"no files matched glob={glob_pat!r}. Top-level: {', '.join(top)}",
                error_class=ERR_EMPTY_SEARCH,
                meta={"hits": 0},
            )
        out = "\n".join(rels[:max_hits])
        if len(rels) > max_hits:
            out += f"\n...({len(rels) - max_hits} more files)"
        return ToolOutput(ok=True, text=out, meta={"hits": len(rels)})

    try:
        rx = re.compile(pattern, re.IGNORECASE)
    except re.error:
        rx = re.compile(re.escape(pattern), re.IGNORECASE)

    hits: list[str] = []
    for f in files:
        if len(hits) >= max_hits:
            break
        try:
            data = f.read_bytes()
        except OSError:
            continue
        if b"\x00" in data[:1024]:
            continue  # skip binary files
        text = data.decode("utf-8", errors="replace")
        rel = rel_display(ctx.workspace, f)
        for lineno, line in enumerate(text.splitlines(), 1):
            if rx.search(line):
                clipped = line.strip()
                if len(clipped) > 160:
                    clipped = clipped[:157] + "..."
                hits.append(f"{rel}:{lineno}: {clipped}")
                if len(hits) >= max_hits:
                    break

    if not hits:
        sample = [rel_display(ctx.workspace, f) for f in files[:10]]
        return ToolOutput(
            ok=True,
            text=(
                f"no matches for {pattern!r} across {len(files)} file(s). "
                f"Sample files: {', '.join(sample) if sample else '(none)'}"
            ),
            error_class=ERR_EMPTY_SEARCH,
            meta={"hits": 0},
        )

    out = "\n".join(hits)
    if len(hits) == max_hits:
        out += f"\n...(capped at {max_hits} hits; narrow path or glob)"
    return ToolOutput(ok=True, text=out, meta={"hits": len(hits)})


def _handle_exec(ctx: ToolContext, args: dict[str, Any]) -> ToolOutput:
    cmd = args.get("cmd")
    if not isinstance(cmd, str) or not cmd.strip():
        return ToolOutput(ok=False, text="error: 'cmd' is required", error_class=ERR_INVALID_ARGS)

    timeout = args.get("timeout", ctx.exec_timeout_s)
    try:
        timeout_s = float(timeout)
    except (TypeError, ValueError):
        timeout_s = ctx.exec_timeout_s

    res = run_command(cmd, ctx.workspace, timeout_s=timeout_s, max_output_bytes=ctx.max_output_bytes)
    parts: list[str] = []
    if res.stdout.strip():
        parts.append(res.stdout.rstrip())
    if res.stderr.strip():
        parts.append(f"[stderr]\n{res.stderr.rstrip()}")
    body = "\n".join(parts) if parts else "(no output)"

    if res.timed_out:
        return ToolOutput(
            ok=False,
            text=f"error: command timed out after {res.duration_ms}ms\n{body}",
            error_class=ERR_EXEC_TIMEOUT,
            exit_code=-1,
            meta={"duration_ms": res.duration_ms},
        )
    if res.exit_code != 0:
        return ToolOutput(
            ok=False,
            text=f"exit {res.exit_code} ({res.duration_ms}ms)\n{body}",
            error_class=ERR_EXEC_FAIL,
            exit_code=res.exit_code,
            meta={"duration_ms": res.duration_ms},
        )
    return ToolOutput(
        ok=True,
        text=f"exit 0 ({res.duration_ms}ms)\n{body}",
        exit_code=0,
        meta={"duration_ms": res.duration_ms},
    )


def _handle_read_obs(ctx: ToolContext, args: dict[str, Any]) -> ToolOutput:
    obs_id = args.get("id")
    if not isinstance(obs_id, str) or not obs_id.strip():
        return ToolOutput(ok=False, text="error: 'id' is required", error_class=ERR_INVALID_ARGS)
    if ctx.obs_reader is None:
        return ToolOutput(ok=False, text="error: observation store unavailable", error_class=ERR_IO)
    start = int(args.get("start", 1))
    end = int(args.get("end", start + 199))
    return ctx.obs_reader(obs_id, start, end)


def _handle_activate_tools(ctx: ToolContext, args: dict[str, Any]) -> ToolOutput:
    if ctx.registry is None:
        return ToolOutput(ok=False, text="error: registry unavailable", error_class=ERR_IO)
    names = args.get("names")
    if not isinstance(names, list) or not all(isinstance(n, str) for n in names):
        catalog = ", ".join(
            f"{s.name} ({s.description})" for s in ctx.registry.inactive_specs()
        )
        return ToolOutput(
            ok=True,
            text=f"optional tools: {catalog or '(none)'}",
            meta={"catalog": [s.name for s in ctx.registry.inactive_specs()]},
        )
    activated, missing = ctx.registry.activate(names)
    msg = f"activated: {', '.join(activated) if activated else '(none)'}"
    if missing:
        msg += f"; unknown: {', '.join(missing)}"
    return ToolOutput(ok=not missing, text=msg, error_class=ERR_TOOL_UNKNOWN if missing else ERR_NONE)


def create_default_registry(*, include_optional: bool = True) -> ToolRegistry:
    """Create Whim's compact core registry.

    Core tools stay intentionally tiny (~1 KB total JSON Schema) so small local
    models keep high tool-call accuracy and low prompt evaluation cost.
    """
    reg = ToolRegistry()
    reg.register(
        ToolSpec(
            name="read",
            description="Read file lines or list a directory.",
            parameters={
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start": {"type": "integer"},
                    "end": {"type": "integer"},
                },
                "required": ["path"],
            },
            handler=_handle_read,
            read_only=True,
            core=True,
        )
    )
    reg.register(
        ToolSpec(
            name="edit",
            description="Replace exact unique text in a file.",
            parameters={
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old": {"type": "string"},
                    "new": {"type": "string"},
                },
                "required": ["path", "old", "new"],
            },
            handler=_handle_edit,
            read_only=False,
            core=True,
        )
    )
    reg.register(
        ToolSpec(
            name="write",
            description="Write full content to a file.",
            parameters={
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                },
                "required": ["path", "content"],
            },
            handler=_handle_write,
            read_only=False,
            core=True,
        )
    )
    reg.register(
        ToolSpec(
            name="find",
            description="Find files by glob and/or regex content match.",
            parameters={
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "glob": {"type": "string"},
                    "path": {"type": "string"},
                },
            },
            handler=_handle_find,
            read_only=True,
            core=True,
        )
    )
    reg.register(
        ToolSpec(
            name="exec",
            description="Run a shell command in the workspace.",
            parameters={
                "type": "object",
                "properties": {
                    "cmd": {"type": "string"},
                },
                "required": ["cmd"],
            },
            handler=_handle_exec,
            read_only=False,
            core=True,
        )
    )
    if include_optional:
        reg.register(
            ToolSpec(
                name="read_obs",
                description="Read lines from a spilled observation ref (e.g. obs_0001).",
                parameters={
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "start": {"type": "integer"},
                        "end": {"type": "integer"},
                    },
                    "required": ["id"],
                },
                handler=_handle_read_obs,
                read_only=True,
                core=False,
            )
        )
        reg.register(
            ToolSpec(
                name="load_tools",
                description="List or activate optional tools by name.",
                parameters={
                    "type": "object",
                    "properties": {
                        "names": {"type": "array", "items": {"type": "string"}},
                    },
                },
                handler=_handle_activate_tools,
                read_only=True,
                core=False,
            )
        )
    return reg
