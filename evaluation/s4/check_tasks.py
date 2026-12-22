"""Sanity-check tasks: the untouched task must fail its grader, and the
reference solution in tasks/<set>/<id>/reference.py (if any) must pass it.

Usage: check_tasks.py <set> [task ...]
"""
from __future__ import annotations

import runpy
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from common import apply_task, grade, load_tasks  # noqa: E402


def main() -> int:
    set_name, only = sys.argv[1], sys.argv[2:]
    bad = 0
    for tid, spec in load_tasks(set_name).items():
        if only and tid not in only:
            continue
        with tempfile.TemporaryDirectory(prefix="whim4-check-") as td:
            wd = Path(td)
            apply_task(spec, wd)
            ok0, d0 = grade(spec, wd, "")
        ref = spec["dir"] / "reference.py"
        ok1, d1 = None, "(no reference)"
        if ref.exists():
            with tempfile.TemporaryDirectory(prefix="whim4-check-") as td:
                wd = Path(td)
                apply_task(spec, wd)
                ns = runpy.run_path(str(ref))
                answer = ns["solve"](wd) or ""
                ok1, d1 = grade(spec, wd, answer)
        status = "OK " if (not ok0 and ok1 is not False) else "BAD"
        bad += status == "BAD"
        print(f"{status} {tid:22s} untouched={ok0} ({d0}) reference={ok1} ({d1})", flush=True)
    return 1 if bad else 0


if __name__ == "__main__":
    raise SystemExit(main())
