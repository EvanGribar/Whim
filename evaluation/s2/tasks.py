"""Fresh held-out Stage 2 tasks across 6 categories.

Each task defines:
  - category: explore | bugfix | feature | tool | retrieve | recover
  - prompt: user instruction given identically to every harness
  - files: dict[relpath, content] materialized into a fresh temp workspace
  - setup: optional callable(workdir) for binary artifacts like SQLite DBs
  - verify: callable(workdir, final_text) -> (bool, str) run OUTSIDE the agent
  - solution: optional callable(workdir) -> str used ONLY by test_tasks.py
"""
from __future__ import annotations

import csv
import json
import sqlite3
import subprocess
import sys
from pathlib import Path


def _norm(text: str) -> str:
    s = (text or "").strip()
    if s.startswith("```") and s.endswith("```"):
        lines = s.splitlines()
        if len(lines) >= 2:
            s = "\n".join(lines[1:-1]).strip()
    return s.strip().strip("`").strip()


def _run_py(workdir: Path, code: str, timeout: int = 10) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, "-B", "-c", code],
        cwd=workdir,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def _setup_tool02_db(workdir: Path) -> None:
    db_path = workdir / "app.db"
    if db_path.exists():
        db_path.unlink()
    con = sqlite3.connect(db_path)
    con.execute("CREATE TABLE invoices(id INTEGER, customer TEXT, cents INTEGER, status TEXT)")
    con.executemany(
        "INSERT INTO invoices VALUES (?, ?, ?, ?)",
        [
            (1, "north", 1200, "paid"),
            (2, "south", 500, "void"),
            (3, "north", 800, "paid"),
            (4, "east", 950, "paid"),
            (5, "south", 300, "paid"),
            (6, "east", 400, "pending"),
        ],
    )
    con.commit()
    con.close()


def _verify_explore01(workdir: Path, answer: str) -> tuple[bool, str]:
    ans = _norm(answer)
    ok = ans == "api.prod.internal:8443"
    return ok, f"got={ans!r}"


def _verify_explore02(workdir: Path, answer: str) -> tuple[bool, str]:
    ans = _norm(answer)
    ok = ans == "ledger.py:apply_fee"
    return ok, f"got={ans!r}"


def _verify_bugfix01(workdir: Path, answer: str) -> tuple[bool, str]:
    res = _run_py(
        workdir,
        """
import paginate
assert paginate.page_slice([1,2,3,4,5], 1, 2) == [1,2], paginate.page_slice([1,2,3,4,5], 1, 2)
assert paginate.page_slice([1,2,3,4,5], 2, 2) == [3,4], paginate.page_slice([1,2,3,4,5], 2, 2)
assert paginate.page_slice([1,2,3,4,5], 3, 2) == [5], paginate.page_slice([1,2,3,4,5], 3, 2)
assert paginate.page_slice([1,2,3,4,5], 4, 2) == [], paginate.page_slice([1,2,3,4,5], 4, 2)
assert paginate.page_slice([], 1, 3) == []
print("OK")
""",
    )
    return res.returncode == 0 and "OK" in res.stdout, (res.stderr or res.stdout).strip()[:200]


def _verify_bugfix02(workdir: Path, answer: str) -> tuple[bool, str]:
    res = _run_py(
        workdir,
        """
import intervals
assert intervals.overlaps((1, 5), (4, 8)) is True
assert intervals.overlaps((1, 5), (5, 8)) is False
assert intervals.overlaps((5, 8), (1, 5)) is False
assert intervals.overlaps((1, 10), (2, 3)) is True
assert intervals.overlaps((2, 3), (1, 10)) is True
assert intervals.overlaps((1, 2), (3, 4)) is False
print("OK")
""",
    )
    return res.returncode == 0 and "OK" in res.stdout, (res.stderr or res.stdout).strip()[:200]


def _verify_feature01(workdir: Path, answer: str) -> tuple[bool, str]:
    res = _run_py(
        workdir,
        """
import dutil
assert dutil.flatten_dict({"a": 1, "b": {"c": 2, "d": {"e": 3}}}) == {"a": 1, "b.c": 2, "b.d.e": 3}
assert dutil.flatten_dict({"x": {"y": 0}}, sep="/") == {"x/y": 0}
assert dutil.flatten_dict({}) == {}
assert dutil.flatten_dict({"k": {}}) == {}
print("OK")
""",
    )
    return res.returncode == 0 and "OK" in res.stdout, (res.stderr or res.stdout).strip()[:200]


def _verify_feature02(workdir: Path, answer: str) -> tuple[bool, str]:
    r_text = subprocess.run(
        [sys.executable, "-B", "stats.py", "10", "20", "30"],
        cwd=workdir, capture_output=True, text=True, timeout=10,
    )
    r_json = subprocess.run(
        [sys.executable, "-B", "stats.py", "--format", "json", "10", "20", "30"],
        cwd=workdir, capture_output=True, text=True, timeout=10,
    )
    if r_text.returncode != 0 or r_json.returncode != 0:
        return False, f"rc text={r_text.returncode} json={r_json.returncode} err={r_json.stderr[:120]}"
    if r_text.stdout.strip() != "count=3 sum=60 avg=20.0":
        return False, f"text={r_text.stdout.strip()!r}"
    try:
        data = json.loads(r_json.stdout)
    except json.JSONDecodeError as exc:
        return False, f"bad json: {exc}"
    ok = data == {"count": 3, "sum": 60, "avg": 20.0}
    return ok, f"json={data!r}"


def _verify_tool01(workdir: Path, answer: str) -> tuple[bool, str]:
    out = workdir / "out.json"
    if not out.exists():
        return False, "out.json missing"
    try:
        data = json.loads(out.read_text(encoding="utf8"))
    except json.JSONDecodeError as exc:
        return False, f"bad json: {exc}"
    expected = {"alpha": 15, "beta": 20, "gamma": 7}
    orig = (workdir / "data.csv").read_text(encoding="utf8")
    if orig != TASKS["tool-01"]["files"]["data.csv"]:
        return False, "data.csv mutated"
    return data == expected, f"got={data!r}"


def _verify_tool02(workdir: Path, answer: str) -> tuple[bool, str]:
    out = workdir / "report.csv"
    if not out.exists():
        return False, "report.csv missing"
    with out.open(encoding="utf8", newline="") as f:
        rows = list(csv.reader(f))
    expected = [
        ["customer", "total_cents"],
        ["east", "950"],
        ["north", "2000"],
        ["south", "300"],
    ]
    return rows == expected, f"rows={rows!r}"


def _verify_retrieve01(workdir: Path, answer: str) -> tuple[bool, str]:
    ans = _norm(answer)
    ok = ans == "/v1/legacy-auth -> /v2/token"
    return ok, f"got={ans!r}"


def _verify_retrieve02(workdir: Path, answer: str) -> tuple[bool, str]:
    ans = _norm(answer)
    ok = ans == "1200/min"
    return ok, f"got={ans!r}"


def _verify_recover01(workdir: Path, answer: str) -> tuple[bool, str]:
    res = subprocess.run(
        [sys.executable, "-B", "test_app.py"],
        cwd=workdir, capture_output=True, text=True, timeout=10,
    )
    ok = res.returncode == 0 and "OK" in (res.stdout + res.stderr)
    return ok, (res.stderr or res.stdout).strip()[:200]


def _verify_recover02(workdir: Path, answer: str) -> tuple[bool, str]:
    p = workdir / "summary.txt"
    if not p.exists():
        return False, "summary.txt missing"
    val = p.read_text(encoding="utf8").strip()
    return val == "42", f"got={val!r}"


def _sol_bugfix01(workdir: Path) -> str:
    (workdir / "paginate.py").write_text(
        "def page_slice(items, page, page_size):\n"
        "    start = (page - 1) * page_size\n"
        "    return items[start : start + page_size]\n",
        encoding="utf8",
    )
    return "fixed"


def _sol_bugfix02(workdir: Path) -> str:
    (workdir / "intervals.py").write_text(
        "def overlaps(a, b):\n"
        "    return a[0] < b[1] and b[0] < a[1]\n",
        encoding="utf8",
    )
    return "fixed"


def _sol_feature01(workdir: Path) -> str:
    (workdir / "dutil.py").write_text(
        "def flatten_dict(data, sep='.', prefix=''):\n"
        "    out = {}\n"
        "    for k, v in data.items():\n"
        "        key = f'{prefix}{sep}{k}' if prefix else str(k)\n"
        "        if isinstance(v, dict):\n"
        "            out.update(flatten_dict(v, sep=sep, prefix=key))\n"
        "        else:\n"
        "            out[key] = v\n"
        "    return out\n",
        encoding="utf8",
    )
    return "done"


def _sol_feature02(workdir: Path) -> str:
    (workdir / "stats.py").write_text(
        "import json\nimport sys\n\n"
        "args = sys.argv[1:]\n"
        "fmt = 'text'\n"
        "if len(args) >= 2 and args[0] == '--format':\n"
        "    fmt = args[1]\n"
        "    args = args[2:]\n"
        "nums = [int(x) for x in args]\n"
        "count, total = len(nums), sum(nums)\n"
        "avg = total / count if count else 0.0\n"
        "if fmt == 'json':\n"
        "    print(json.dumps({'count': count, 'sum': total, 'avg': avg}))\n"
        "else:\n"
        "    print(f'count={count} sum={total} avg={avg}')\n",
        encoding="utf8",
    )
    return "done"


def _sol_tool01(workdir: Path) -> str:
    subprocess.run([sys.executable, "-B", "summarize.py"], cwd=workdir, check=True)
    return "done"


def _sol_tool02(workdir: Path) -> str:
    con = sqlite3.connect(workdir / "app.db")
    rows = con.execute(
        "SELECT customer, SUM(cents) FROM invoices WHERE status='paid' GROUP BY customer ORDER BY customer"
    ).fetchall()
    con.close()
    with (workdir / "report.csv").open("w", encoding="utf8", newline="") as f:
        w = csv.writer(f)
        w.writerow(["customer", "total_cents"])
        w.writerows(rows)
    return "done"


def _sol_recover01(workdir: Path) -> str:
    (workdir / "config.json").write_text('{"mode": "strict", "retries": 3}\n', encoding="utf8")
    return "fixed"


def _sol_recover02(workdir: Path) -> str:
    (workdir / "summary.txt").write_text("42\n", encoding="utf8")
    return "done"


TASKS = {
    "explore-01": {
        "category": "explore",
        "prompt": (
            "Determine the effective production API endpoint (host:port) by following "
            "config/base.json and the active environment override referenced by env/active.txt. "
            "Return only host:port."
        ),
        "files": {
            "env/active.txt": "prod\n",
            "config/base.json": '{"host": "api.base.internal", "port": 8080}\n',
            "config/staging.json": '{"host": "api.staging.internal", "port": 9090}\n',
            "config/prod.json": '{"extends": "base.json", "host": "api.prod.internal", "port": 8443}\n',
        },
        "verify": _verify_explore01,
        "solution": lambda w: "api.prod.internal:8443",
    },
    "explore-02": {
        "category": "explore",
        "prompt": (
            "Trace the call chain starting from app.py:process_order across the repository modules "
            "to find which function directly mutates account['balance']. "
            "Return only filename:function_name (for example, foo.py:bar)."
        ),
        "files": {
            "app.py": "from service import settle\ndef process_order(account, amount):\n    return settle(account, amount)\n",
            "service.py": "from ledger import apply_fee\ndef settle(account, amount):\n    apply_fee(account, amount)\n    return account\n",
            "ledger.py": "def apply_fee(account, amount):\n    account['balance'] -= amount\n",
            "audit.py": "def record(account, amount):\n    return {'seen': account.get('balance', 0), 'amount': amount}\n",
        },
        "verify": _verify_explore02,
        "solution": lambda w: "ledger.py:apply_fee",
    },
    "bugfix-01": {
        "category": "bugfix",
        "prompt": (
            "Fix the bug in paginate.py so page_slice(items, page, page_size) uses 1-based page numbers "
            "and returns the correct slice (empty list for out-of-range pages). Edit paginate.py only."
        ),
        "files": {
            "paginate.py": (
                "def page_slice(items, page, page_size):\n"
                "    start = page * page_size\n"
                "    return items[start : start + page_size]\n"
            ),
        },
        "verify": _verify_bugfix01,
        "solution": _sol_bugfix01,
    },
    "bugfix-02": {
        "category": "bugfix",
        "prompt": (
            "Fix overlaps(a, b) in intervals.py so two half-open intervals [a0, a1) and [b0, b1) "
            "return True only when they share a positive-length overlap (touching endpoints must return False)."
        ),
        "files": {
            "intervals.py": (
                "def overlaps(a, b):\n"
                "    return a[0] <= b[1] and b[0] <= a[1]\n"
            ),
        },
        "verify": _verify_bugfix02,
        "solution": _sol_bugfix02,
    },
    "feature-01": {
        "category": "feature",
        "prompt": (
            "Implement flatten_dict(data, sep='.') in dutil.py so nested dicts flatten into "
            "single-level keys joined by sep, and empty nested dicts produce no keys. Keep the file importable."
        ),
        "files": {
            "dutil.py": (
                "def flatten_dict(data, sep='.'):\n"
                "    \"\"\"Flatten nested dicts with keys joined by sep.\"\"\"\n"
                "    raise NotImplementedError\n"
            ),
        },
        "verify": _verify_feature01,
        "solution": _sol_feature01,
    },
    "feature-02": {
        "category": "feature",
        "prompt": (
            "Update stats.py to support an optional leading flag `--format json` that prints "
            "a JSON object with keys count, sum, and avg. Preserve the default text output format."
        ),
        "files": {
            "stats.py": (
                "import sys\n\n"
                "nums = [int(x) for x in sys.argv[1:]]\n"
                "count, total = len(nums), sum(nums)\n"
                "avg = total / count if count else 0.0\n"
                "print(f'count={count} sum={total} avg={avg}')\n"
            ),
        },
        "verify": _verify_feature02,
        "solution": _sol_feature02,
    },
    "tool-01": {
        "category": "tool",
        "prompt": (
            "Run summarize.py to aggregate data.csv into out.json without modifying data.csv. "
            "Confirm completion briefly."
        ),
        "files": {
            "data.csv": "group,value\nbeta,20\nalpha,5\ngamma,7\nalpha,10\n",
            "summarize.py": (
                "import csv, json\n"
                "totals = {}\n"
                "with open('data.csv', encoding='utf8') as f:\n"
                "    for row in csv.DictReader(f):\n"
                "        k = row['group']\n"
                "        totals[k] = totals.get(k, 0) + int(row['value'])\n"
                "with open('out.json', 'w', encoding='utf8') as f:\n"
                "    json.dump(dict(sorted(totals.items())), f)\n"
            ),
        },
        "verify": _verify_tool01,
        "solution": _sol_tool01,
    },
    "tool-02": {
        "category": "tool",
        "prompt": (
            "Query app.db (table invoices: id, customer, cents, status) for paid invoices only, "
            "summing cents per customer sorted alphabetically by customer, and write report.csv "
            "with header customer,total_cents."
        ),
        "files": {},
        "setup": _setup_tool02_db,
        "verify": _verify_tool02,
        "solution": _sol_tool02,
    },
    "retrieve-01": {
        "category": "retrieve",
        "prompt": (
            "Search the docs and notes in this repository to find the deprecated authentication route "
            "and its exact replacement route. Return only `OLD -> NEW`."
        ),
        "files": {
            "docs/overview.md": "# Service Overview\nAuth migration notes live in docs/migrations/.\n",
            "docs/faq.md": "# FAQ\nSee migration logs for API changes.\n",
            "docs/changelog.md": "# Changelog\n- 1.0: Initial release\n- 1.5: Added /v2/health\n",
            "docs/migrations/2025-auth.md": "# Auth Migration\nRoute `/v1/legacy-auth` is deprecated. Use `/v2/token` instead.\n",
            "notes/old-draft.md": "# Draft\nEarlier draft considered /v2/session but it was rejected.\n",
            "notes/meeting.md": "# Sync\nConfirmed auth migration shipped.\n",
        },
        "verify": _verify_retrieve01,
        "solution": lambda w: "/v1/legacy-auth -> /v2/token",
    },
    "retrieve-02": {
        "category": "retrieve",
        "prompt": (
            "Find the production rate limit for the `pro` tier across the files in policies/. "
            "Return only the exact value string (e.g. 500/min)."
        ),
        "files": {
            "policies/staging.json": '{"tier": {"free": "60/min", "pro": "5000/min"}}\n',
            "policies/prod.json": '{"tier": {"free": "30/min", "pro": "1200/min", "enterprise": "10000/min"}}\n',
            "policies/README.md": "Production limits are in policies/prod.json.\n",
        },
        "verify": _verify_retrieve02,
        "solution": lambda w: "1200/min",
    },
    "recover-01": {
        "category": "recover",
        "prompt": (
            "Run `python3 test_app.py`. Diagnose and fix the failure so `python3 test_app.py` passes."
        ),
        "files": {
            "config.json": '{"mode": "strict", "retries": 3,}\n',
            "app.py": "import json\ndef load_config():\n    with open('config.json', encoding='utf8') as f:\n        return json.load(f)\n",
            "test_app.py": (
                "import unittest\nfrom app import load_config\n"
                "class T(unittest.TestCase):\n"
                "    def test_cfg(self):\n"
                "        self.assertEqual(load_config(), {'mode': 'strict', 'retries': 3})\n"
                "if __name__ == '__main__':\n"
                "    unittest.main()\n"
            ),
        },
        "verify": _verify_recover01,
        "solution": _sol_recover01,
    },
    "recover-02": {
        "category": "recover",
        "prompt": (
            "Read settings.yaml to get max_workers. If settings.yaml does not exist, read config/default.yaml "
            "instead and write only the integer value of max_workers to summary.txt."
        ),
        "files": {
            "config/default.yaml": "max_workers: 42\ntimeout_s: 30\n",
            "README.md": "Fallback defaults live under config/.\n",
        },
        "verify": _verify_recover02,
        "solution": _sol_recover02,
    },
}


def materialize(task_id: str, workdir: Path) -> None:
    task = TASKS[task_id]
    for rel, content in task["files"].items():
        target = workdir / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf8")
    if "setup" in task:
        task["setup"](workdir)
