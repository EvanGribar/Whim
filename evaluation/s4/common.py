"""Stage 4 task materialization and grading.

A task is a base fixture (a committed project under fixtures/, or a snapshot of
Whim's own Rust source), plus text replacements that inject a bug or set up a
request, extra files, and a hidden grader the agent never sees.
"""
from __future__ import annotations

import os
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any, Callable

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
FIXTURES = HERE / "fixtures"

# Paths of the Whim repository copied into the "whim" base. Never the
# evaluation directory: it holds the hidden graders.
WHIM_COMMIT = "ce4afe61ee2bc8f199cb89a5cac03bf2b022d3db"
WHIM_SNAPSHOT = ["Cargo.toml", "Cargo.lock", "README.md", "src", "tests", "examples", "docs"]


def _copy_tree(src: Path, dst: Path) -> None:
    for p in sorted(src.rglob("*")):
        if "__pycache__" in p.parts or p.suffix == ".pyc":
            continue
        rel = p.relative_to(src)
        t = dst / rel
        if p.is_dir():
            t.mkdir(parents=True, exist_ok=True)
        else:
            t.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(p, t)


def materialize_base(base: str, workdir: Path) -> None:
    if base == "whim":
        # A fixed commit, so the task does not change as Whim itself does.
        tar = subprocess.run(["git", "archive", WHIM_COMMIT, *WHIM_SNAPSHOT], cwd=REPO, check=True, capture_output=True).stdout
        subprocess.run(["tar", "-x", "-C", str(workdir)], input=tar, check=True)
        return
    _copy_tree(FIXTURES / base, workdir)


def apply_task(spec: dict[str, Any], workdir: Path) -> None:
    materialize_base(spec["base"], workdir)
    for rel, old, new in spec.get("replace", []):
        p = workdir / rel
        text = p.read_text(encoding="utf8")
        n = text.count(old)
        if n != 1:
            raise RuntimeError(f"{spec['id']}: replacement target found {n} times in {rel}")
        p.write_text(text.replace(old, new), encoding="utf8")
    for rel in spec.get("delete", []):
        (workdir / rel).unlink()
    files_dir = spec["dir"] / "files"
    if files_dir.is_dir():
        _copy_tree(files_dir, workdir)
    gen = spec.get("generate")
    if gen is not None:
        gen(workdir)
    subprocess.run(["git", "init", "-q"], cwd=workdir, check=True)
    subprocess.run(["git", "add", "-A"], cwd=workdir, check=True)
    subprocess.run(["git", "-c", "user.email=e@e", "-c", "user.name=e", "commit", "-qm", "init"], cwd=workdir, check=True)


def _tail(r: subprocess.CompletedProcess) -> str:
    lines = (r.stdout + r.stderr).strip().splitlines()
    return lines[-1][:200] if lines else f"rc={r.returncode}"


def grade(spec: dict[str, Any], workdir: Path, answer: str) -> tuple[bool, str]:
    g = spec["grade"]
    kind = g["type"]
    if kind == "exact":
        got = (answer or "").strip().strip("`").strip()
        ok = got in g["answers"]
        return ok, f"answer={got[:80]!r}"
    if kind == "pytest":
        return _grade_pytest(spec, workdir)
    if kind == "cargo":
        return _grade_cargo(spec, workdir)
    raise ValueError(kind)


def _restore_tests(spec: dict[str, Any], workdir: Path) -> None:
    """Put the fixture's original tests back so edited tests cannot pass a task."""
    pristine = Path(tempfile.mkdtemp(prefix="whim4-pristine-"))
    try:
        materialize_base(spec["base"], pristine)
        for rel in spec["grade"].get("restore", []):
            src, dst = pristine / rel, workdir / rel
            if dst.exists():
                shutil.rmtree(dst) if dst.is_dir() else dst.unlink()
            if src.is_dir():
                _copy_tree(src, dst)
            elif src.exists():
                shutil.copyfile(src, dst)
    finally:
        shutil.rmtree(pristine, ignore_errors=True)


def _grade_pytest(spec: dict[str, Any], workdir: Path) -> tuple[bool, str]:
    _restore_tests(spec, workdir)
    hidden = spec["dir"] / "hidden"
    with tempfile.TemporaryDirectory(prefix="whim4-hidden-") as td:
        for p in hidden.glob("*.py"):
            shutil.copyfile(p, Path(td) / p.name)
        targets = [td] + [str(workdir / t) for t in spec["grade"].get("also", ["tests"])]
        env = dict(os.environ, PYTHONPATH=str(workdir), PYTHONDONTWRITEBYTECODE="1")
        r = subprocess.run(
            [sys.executable, "-B", "-m", "pytest", "-q", "-p", "no:cacheprovider", "--rootdir", str(workdir), *targets],
            cwd=workdir, capture_output=True, text=True, timeout=300, env=env,
        )
    return r.returncode == 0, _tail(r)


def _grade_cargo(spec: dict[str, Any], workdir: Path) -> tuple[bool, str]:
    _restore_tests(spec, workdir)
    for p in (spec["dir"] / "hidden").glob("*.rs"):
        shutil.copyfile(p, workdir / "tests" / p.name)
    env = dict(os.environ, CARGO_TARGET_DIR=str(workdir / "target"), CARGO_NET_OFFLINE="true")
    args = spec["grade"].get("args", [])
    r = subprocess.run(["cargo", "test", "-q", *args], cwd=workdir, capture_output=True, text=True, timeout=900, env=env)
    return r.returncode == 0, _tail(r)


def load_tasks(set_name: str) -> dict[str, dict[str, Any]]:
    """Import tasks/<set_name>.py and attach each task's directory."""
    import importlib.util

    path = HERE / "tasks" / f"{set_name}.py"
    mod_spec = importlib.util.spec_from_file_location(f"s4_tasks_{set_name}", path)
    mod = importlib.util.module_from_spec(mod_spec)
    mod_spec.loader.exec_module(mod)
    out = {}
    for tid, spec in mod.TASKS.items():
        spec = dict(spec, id=tid, set=set_name, dir=HERE / "tasks" / set_name / tid)
        out[tid] = spec
    return out


def seeded(seed: int) -> random.Random:
    return random.Random(seed)


Generator = Callable[[Path], None]
