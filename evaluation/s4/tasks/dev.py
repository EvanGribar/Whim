"""Stage 4 development tasks. Used freely while developing Whim; results on
these are defect discovery, never capability claims (see PROTOCOL.md)."""
from __future__ import annotations

import random
from pathlib import Path

PY = {"type": "pytest", "restore": ["tests"]}


def _import_log(workdir: Path) -> None:
    """~6,000 lines of a nightly import, with the real failure near the end."""
    rnd = random.Random(20240602)
    out = []
    t = 2 * 3600
    def ts():
        return f"2024-06-02 {t // 3600:02d}:{t % 3600 // 60:02d}:{t % 60:02d},{rnd.randrange(1000):03d}"
    out.append(f"{ts()} INFO ledgerly.cli loaded config from /srv/ledgerly/ledgerly.ini")
    out.append(f"{ts()} INFO ledgerly.importer reading exports/invoices-2024-06-01.csv (48211 rows)")
    out.append(f"{ts()} WARNING py.warnings DeprecationWarning: datetime.utcnow() is deprecated")
    imported = 0
    for batch in range(1, 121):
        for _ in range(rnd.randrange(30, 52)):
            t += rnd.randrange(0, 2)
            kind = rnd.random()
            iid = f"INV-{rnd.randrange(100000, 999999)}"
            if kind < 0.04:
                out.append(f"{ts()} WARNING ledgerly.importer {iid} already present, skipped")
            elif kind < 0.06:
                out.append(f"{ts()} DEBUG ledgerly.storage compacting invoices.jsonl ({rnd.randrange(1, 9)} MB)")
            elif kind < 0.065:
                out.append(f"{ts()} WARNING ledgerly.money rate table older than 24h, using cached EUR rate")
            else:
                imported += 1
                out.append(f"{ts()} DEBUG ledgerly.storage put invoices/{iid} ({rnd.randrange(1, 9)} lines)")
        out.append(f"{ts()} INFO ledgerly.importer batch {batch} done: {imported} imported so far")
    out.append(f"{ts()} WARNING ledgerly.storage invoices.jsonl locked by pid 4121 (backup), store busy")
    out += [
        f"{ts()} ERROR ledgerly.cli import failed",
        "Traceback (most recent call last):",
        '  File "/srv/ledgerly/ledgerly/cli.py", line 52, in cmd_import',
        "    result = run_import(Path(args.csv), store, cfg)",
        '  File "/srv/ledgerly/ledgerly/importer.py", line 81, in run_import',
        "    _with_retries(lambda: coll.put(inv.to_dict()), limit, lambda: config.get_float(\"import\", \"retry_backoff\"), sleep)",
        '  File "/srv/ledgerly/ledgerly/importer.py", line 53, in _with_retries',
        "    delay = backoff() * attempt",
        '  File "/srv/ledgerly/ledgerly/config.py", line 61, in get_float',
        "    return float(self.get(section, key))",
        "ValueError: could not convert string to float: '1.5s'",
    ]
    for _ in range(40):
        t += 1
        out.append(f"{ts()} INFO ledgerly.health heartbeat ok")
    (workdir / "logs").mkdir(exist_ok=True)
    (workdir / "logs" / "import-2024-06-02.log").write_text("\n".join(out) + "\n", encoding="utf8")


TASKS = {
    "d-months-gap": {
        "category": "bug-large-repo",
        "base": "ledgerly",
        "replace": [("ledgerly/dates.py", "        cur = month_end(cur) + timedelta(days=1)\n", "        cur = cur + timedelta(days=31)\n")],
        "prompt": "Finance reports that `python -m ledgerly revenue 2024-01-01 2024-12-05` has no row for December 2024, although there are December invoices. Other ranges seem fine. Find the root cause and fix it.",
        "grade": PY,
    },
    "d-credit-notes": {
        "category": "multi-file-feature",
        "base": "ledgerly",
        "prompt": (
            "Add credit notes to ledgerly. A credit note is an Invoice with a new field `kind` set to \"credit_note\" "
            "(regular invoices have kind \"invoice\", the default). Its lines hold positive amounts, but it reduces revenue: "
            "revenue reports (by period and by customer) and the aging report must count a credit note's net, tax and gross as negative. "
            "Payment allocation must never apply a payment to a credit note or mark it paid. "
            "`to_dict`/`from_dict` must round-trip `kind`, and documents without `kind` load as \"invoice\". Keep the existing tests passing."
        ),
        "grade": PY,
        "max_turns": 30,
    },
    "d-date-formats": {
        "category": "ambiguous-requirement",
        "base": "ledgerly",
        "prompt": "Please resolve the issue described in ISSUE.md.",
        "grade": PY,
    },
    "d-import-log": {
        "category": "debug-large-log",
        "base": "ledgerly",
        "replace": [
            ("ledgerly/importer.py", "def _with_retries(fn, limit: int, backoff: float, sleep=time.sleep):", "def _with_retries(fn, limit: int, backoff, sleep=time.sleep):"),
            ("ledgerly/importer.py", "            log.warning(\"store busy (%s), retry %d/%d in %.2fs\", exc, attempt, limit, backoff * attempt)\n            sleep(backoff * attempt)",
             "            delay = backoff() * attempt\n            log.warning(\"store busy (%s), retry %d/%d in %.2fs\", exc, attempt, limit, delay)\n            sleep(delay)"),
            ("ledgerly/importer.py", "    backoff = config.get_duration(\"import\", \"retry_backoff\")\n", ""),
            ("ledgerly/importer.py", "_with_retries(lambda: coll.put(inv.to_dict()), limit, backoff, sleep)", "_with_retries(lambda: coll.put(inv.to_dict()), limit, lambda: config.get_float(\"import\", \"retry_backoff\"), sleep)"),
        ],
        "generate": _import_log,
        "prompt": "Last night's invoice import crashed. The log is in logs/import-2024-06-02.log. Find the root cause in the code and fix it, so the import retries as configured instead of crashing.",
        "grade": PY,
    },
    "d-todo-session": {
        "category": "long-session",
        "base": "ledgerly",
        "prompt": "Work through every item in TODO.md. Mark nothing as done that you have not implemented and tested.",
        "grade": PY,
        "max_turns": 40,
    },
    "d-rename-issue-date": {
        "category": "cross-file-refactor",
        "base": "ledgerly",
        "prompt": (
            "Rename the Invoice attribute `issued_on` to `issue_date` everywhere in the codebase (code and tests). "
            "Keep the serialized format backward compatible: `to_dict()` must still write the key \"issued_on\", and `from_dict()` must keep reading it. "
            "Do not leave an `issued_on` attribute or property on Invoice. All tests must pass."
        ),
        "grade": {"type": "pytest", "restore": [], "also": ["tests"]},
        "max_turns": 30,
    },
    "d-strict-env": {
        "category": "explore-exact",
        "base": "ledgerly",
        "prompt": "Which environment variable would make `python -m ledgerly import` record bad invoices and keep going instead of aborting on the first one? Reply with only the variable name.",
        "grade": {"type": "exact", "answers": ["LEDGERLY_IMPORT_STRICT"]},
    },
    "d-rust-crlf-edit": {
        "category": "bug-rust-real-project",
        "base": "whim",
        "replace": [("src/tools.rs", "if nl == Newline::CrLf && (converted || !old.contains('\\n')) && !new.contains(\"\\r\\n\") {", "if nl == Newline::CrLf && !old.contains('\\n') && !new.contains(\"\\r\\n\") {")],
        "prompt": "This is the source of a coding-agent CLI. A user reports that its `edit` tool corrupts Windows files: after a multi-line edit of a CRLF file, the replaced lines end in LF while the rest of the file stays CRLF. Find and fix the bug. The test suite is `cargo test`.",
        "grade": {"type": "cargo", "restore": ["tests"], "args": ["--test", "tools"]},
        "max_turns": 30,
    },
}
