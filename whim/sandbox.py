"""Workspace path containment and bounded subprocess execution."""

from __future__ import annotations

import os
import signal
import subprocess
from dataclasses import dataclass
from pathlib import Path

IGNORED_DIRS = frozenset(
    {".git", ".hg", ".svn", ".whim", "__pycache__", "node_modules", ".venv", "venv", "dist", "target"}
)

# Environment variables stripped from child shells by default to avoid leaking secrets.
_SECRET_ENV_SUBSTRINGS = ("API_KEY", "SECRET", "TOKEN", "PASSWORD", "CREDENTIAL")


class PathBoundaryError(ValueError):
    """Raised when a path escapes the allowed workspace root."""


@dataclass(frozen=True)
class ExecResult:
    cmd: str
    exit_code: int
    stdout: str
    stderr: str
    timed_out: bool
    truncated: bool
    duration_ms: int


def resolve_in_workspace(root: Path, raw_path: str, *, allow_missing: bool = True) -> Path:
    """Resolve `raw_path` relative to `root` and verify it stays inside `root`.

    Defends against `..` traversal and symlink escapes by resolving both the
    workspace root and the target path (or its nearest existing ancestor when
    `allow_missing` is True).
    """
    if not raw_path or not raw_path.strip():
        raise PathBoundaryError("empty path")

    base = root.resolve()
    candidate = Path(raw_path)
    if not candidate.is_absolute():
        candidate = base / candidate

    if allow_missing:
        # Resolve the deepest existing ancestor to defeat symlink escapes on new files.
        resolved = candidate.resolve(strict=False)
    else:
        resolved = candidate.resolve(strict=True)

    try:
        resolved.relative_to(base)
    except ValueError as exc:
        raise PathBoundaryError(f"path escapes workspace: {raw_path}") from exc

    return resolved


def rel_display(root: Path, path: Path) -> str:
    """Return a clean POSIX-style path relative to `root`."""
    try:
        return path.resolve(strict=False).relative_to(root.resolve()).as_posix()
    except ValueError:
        return path.as_posix()


def filtered_env(extra: dict[str, str] | None = None) -> dict[str, str]:
    """Return a sanitized copy of os.environ without obvious secret variables."""
    env: dict[str, str] = {}
    for k, v in os.environ.items():
        upper = k.upper()
        if any(tok in upper for tok in _SECRET_ENV_SUBSTRINGS):
            continue
        env[k] = v
    if extra:
        env.update(extra)
    return env


def _kill_process_tree(proc: subprocess.Popen[bytes]) -> None:
    """Terminate a subprocess and its children on Windows or POSIX."""
    try:
        if os.name == "nt":
            subprocess.run(
                ["taskkill", "/F", "/T", "/PID", str(proc.pid)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=5,
                check=False,
            )
        else:
            os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
    except (OSError, subprocess.SubprocessError):
        try:
            proc.kill()
        except OSError:
            pass


def run_command(
    cmd: str,
    cwd: Path,
    *,
    timeout_s: float = 30.0,
    max_output_bytes: int = 32_768,
    env: dict[str, str] | None = None,
) -> ExecResult:
    """Run a shell command in `cwd` with timeout, tree kill, and output caps."""
    import time

    start = time.monotonic()
    kwargs: dict[str, object] = {
        "shell": True,
        "cwd": str(cwd),
        "stdout": subprocess.PIPE,
        "stderr": subprocess.PIPE,
        "stdin": subprocess.DEVNULL,
        "env": env if env is not None else filtered_env(),
    }
    if os.name != "nt":
        kwargs["start_new_session"] = True
    else:
        kwargs["creationflags"] = subprocess.CREATE_NEW_PROCESS_GROUP  # type: ignore[attr-defined]

    proc = subprocess.Popen(cmd, **kwargs)  # type: ignore[arg-type]
    timed_out = False
    try:
        raw_out, raw_err = proc.communicate(timeout=max(0.5, min(timeout_s, 300.0)))
    except subprocess.TimeoutExpired:
        timed_out = True
        _kill_process_tree(proc)
        raw_out, raw_err = proc.communicate()

    duration_ms = int((time.monotonic() - start) * 1000)
    truncated = len(raw_out) > max_output_bytes or len(raw_err) > max_output_bytes

    def _decode(data: bytes) -> str:
        if len(data) > max_output_bytes:
            half = max_output_bytes // 2
            data = data[:half] + b"\n...[truncated]...\n" + data[-half:]
        return data.decode("utf-8", errors="replace")

    exit_code = -1 if timed_out else (proc.returncode if proc.returncode is not None else -1)
    return ExecResult(
        cmd=cmd,
        exit_code=exit_code,
        stdout=_decode(raw_out),
        stderr=_decode(raw_err),
        timed_out=timed_out,
        truncated=truncated,
        duration_ms=duration_ms,
    )
