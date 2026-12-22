"""Stage 4 holdout tasks. Written before any Stage 4 change to Whim and sealed
by HOLDOUT.sha256. Not run or inspected for tuning until the Whim commit under
test is frozen (see PROTOCOL.md)."""
from __future__ import annotations

import random
from pathlib import Path

PY = {"type": "pytest", "restore": ["tests"]}

DEPOTS = ["CHI", "NYC", "DAL", "LAX", "TOR", "MEX"]


def _route_log(workdir: Path) -> None:
    """~5,000 lines from the route planner, failing only for some lanes."""
    rnd = random.Random(7741)
    ok_pairs = [("CHI", "NYC"), ("CHI", "DAL"), ("DAL", "LAX"), ("CHI", "LAX"), ("CHI", "TOR"), ("NYC", "TOR"), ("DAL", "MEX"), ("CHI", "MEX"), ("NYC", "LAX"), ("DAL", "TOR")]
    bad_pairs = [("TOR", "LAX"), ("MEX", "CHI"), ("LAX", "NYC"), ("TOR", "CHI")]
    out = []
    t = 6 * 3600
    for i in range(5200):
        t += rnd.randrange(0, 3)
        stamp = f"2024-05-14T{t // 3600 % 24:02d}:{t % 3600 // 60:02d}:{t % 60:02d}Z"
        req = f"req-{rnd.randrange(16**8):08x}"
        r = rnd.random()
        if r < 0.025:
            a, b = rnd.choice(bad_pairs)
            out.append(f"{stamp} ERROR planner {req} route {a}->{b} failed: NoRoute: no route {a}->{b} within 4 hops")
        elif r < 0.04:
            out.append(f"{stamp} WARN  planner {req} slow response from geocoder ({rnd.randrange(900, 4000)} ms)")
        elif r < 0.05:
            out.append(f"{stamp} WARN  planner {req} postcode {rnd.randrange(10000, 99999)} not in zone map, defaulting to zone 5")
        else:
            a, b = rnd.choice(ok_pairs)
            out.append(f"{stamp} INFO  planner {req} route {a}->{b} ok ({rnd.randrange(8, 45)}.{rnd.randrange(10)} h)")
    (workdir / "logs").mkdir(exist_ok=True)
    (workdir / "logs" / "planner-2024-05-14.log").write_text("\n".join(out) + "\n", encoding="utf8")


TASKS = {
    "h-mm-dims": {
        "category": "bug-large-repo",
        "base": "shipyard",
        "replace": [("shipyard/units.py", '"mm": Decimal("0.1")', '"mm": Decimal("10")')],
        "prompt": "Customer service says quotes are absurdly expensive whenever the parcel dimensions are entered in millimetres, for example `python -m shipyard quote --postcode 10001 --weight 2kg --dims 400x300x200mm`. The same parcel entered as 40x30x20 is quoted correctly. Find the root cause and fix it.",
        "grade": PY,
    },
    "h-hazmat": {
        "category": "multi-file-feature",
        "base": "shipyard",
        "prompt": (
            "Add hazardous-materials parcels. `Parcel` gets a boolean field `hazmat` (default False) that `to_dict`/`from_dict` round-trip; "
            "records without the key load as False. Quotes add a surcharge named \"hazmat\" equal to the new setting `rating.hazmat_surcharge` "
            "(default 35.00) for each hazmat parcel in the shipment; fuel surcharge stays a percentage of the base price only. "
            "Manifest lines get a `hazmat` field with the number of hazmat parcels in the shipment, and the text manifest appends \" HAZMAT\" "
            "to the line of any shipment that has one. Document the setting in docs/settings.md. Keep existing tests passing."
        ),
        "grade": PY,
        "max_turns": 30,
    },
    "h-window-formats": {
        "category": "ambiguous-requirement",
        "base": "shipyard",
        "prompt": "Please resolve the issue in ISSUE.md.",
        "grade": PY,
    },
    "h-route-log": {
        "category": "debug-large-log",
        "base": "shipyard",
        "replace": [("shipyard/routing.py", 'if item.get("bidirectional", True):', 'if item.get("bidirectional"):')],
        "generate": _route_log,
        "prompt": "The route planner started failing some requests after yesterday's deploy. Its log is logs/planner-2024-05-14.log. Work out what is wrong from the log and the code, and fix the root cause.",
        "grade": PY,
    },
    "h-todo-session": {
        "category": "long-session",
        "base": "shipyard",
        "prompt": "Implement every item in TODO.md. Don't mark anything done that you haven't implemented and tested.",
        "grade": PY,
        "max_turns": 40,
    },
    "h-rename-weight": {
        "category": "cross-file-refactor",
        "base": "shipyard",
        "prompt": (
            "Rename the Parcel attribute `weight` to `weight_kg` throughout the code and tests, so the unit is obvious. "
            "Keep the stored format unchanged: `to_dict()` still writes the key \"weight\" and `from_dict()` still reads it. "
            "Do not keep a `weight` attribute or property on Parcel. All tests must pass."
        ),
        "grade": {"type": "pytest", "restore": [], "also": ["tests"]},
        "max_turns": 30,
    },
    "h-default-quote": {
        "category": "explore-exact",
        "base": "shipyard",
        "prompt": "With the built-in default settings only (ignore shipyard.toml and any environment overrides), what total price would shipyard quote for one non-residential 2.3 kg parcel measuring 40x30x20 cm, sent from the CHI depot to US postcode 10001 by a standard-tier customer? Reply with only the number.",
        "grade": {"type": "exact", "answers": ["15.73", "15.73 USD", "$15.73", "USD 15.73"]},
    },
    "h-rust-tail-panic": {
        "category": "bug-rust-real-project",
        "base": "whim",
        "replace": [("src/text.rs", "    &s[ceil_boundary(s, s.len().saturating_sub(max))..]\n", "    &s[s.len().saturating_sub(max)..]\n")],
        "prompt": "This is the source of a coding-agent CLI written in Rust. Users report that it sometimes panics with \"byte index N is not a char boundary\" when a long command output containing non-ASCII text (for example Japanese log lines or emoji) gets shortened for display. Find and fix the bug, and add a regression test. The test suite is `cargo test`.",
        "grade": {"type": "cargo", "restore": ["tests"], "args": ["--test", "zz_hidden_text"]},
        "max_turns": 30,
    },
}
