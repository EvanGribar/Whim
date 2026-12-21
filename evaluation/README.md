# Evaluation

See the [Stage 2 local harness report](STAGE2.md) for the Stage 1 audit, pinned Pi/OpenCode/Loop integration, held-out tasks, and measured results. See the [Stage 1 pilot](PILOT.md) for the earlier baseline runs. The synthetic exercise below can run without model downloads.

## Stage 0 instrumentation exercise

Run from the repository root with Python 3.10+ and the standard library.
Choose a fresh output path each time. The writer refuses to overwrite a file.

```powershell
python -B -m unittest discover -s evaluation -v
python -B evaluation/stage0.py run stage0.jsonl
python -B evaluation/stage0.py replay stage0.jsonl
```

Top-level discovery (`unittest discover -s evaluation -v`) runs all Stage 0,
Stage 1 pilot, and Stage 2 tests (including the 12 Stage 2 task oracles, runner,
and analyzer tests). Stage 2 tests can also be run directly with
`python -B -m unittest discover -s evaluation/s2 -v`.

The expected summary has 12 passes across 31 actions, including four denials,
two missing-file errors and one repeated read. A task can pass with errors
only when its ordered error list matches. Failures count toward attempts.
A failed task or invalid trace produces a nonzero exit code.

## Scope

The fixtures use isolated in-memory dictionaries and scripted actions.
Only existing, explicitly writable keys can change. Shell and network
actions have no implementation and are denied. This tests policy accounting
and does not establish OS isolation. The verifier compares the entire final
file map, answer and errors against fixture expectations. Code snippets are
inert strings. Exact text checks are suitable here only. The scripted answers
do not depend on model reasoning. Never use these fixtures as held-out tasks.

## Trace contract

Each JSONL line is a self-contained synthetic variant of the
[version 1 draft](../docs/BENCHMARKS.md). Task hashes cover sorted JSON
and runner/verifier hashes cover the script bytes. Model, commit, unavailable
usage, RAM and timeout fields are null. No separate trace file is needed.
The ordered events contain an operation, status, zero-based index in the
sorted file list for successful reads/writes, and elapsed nanoseconds.
Use public synthetic fixtures only. File contents and action arguments
are omitted, but writable names and environment metadata are visible.

Calls include answers. Failures include denials. A repeated read is a second
successful read of the same key since its last successful write. Wall time
covers fixture reset through verification, excluding interpreter startup,
fixture loading and trace export. Replay recomputes tool totals and tool time,
rejects duplicate run IDs and counts recorded verdicts without executing
actions. It cannot independently authenticate a trace or regrade omitted content.

## Pilot preparation, December 19, 2026

[Source pins](references.json) record Git HEAD revisions checked against
upstream README and license files. Pi resolves to earendil-works/pi.
These are source selections only. No competitor binaries were built or
benchmarked. The locally installed OpenCode package was not assumed to
match the pin.

The initial machine runs Windows build 26300 with a Ryzen 7 PRO 8840HS,
Radeon 780M integrated graphics, 64,066,641,920 bytes of physical RAM
and Python 3.14.3. Treat graphics memory as shared and measure inference
memory separately. API budget is $0. The [local lock file](local.json)
pins the runtime archive and two model downloads. Matching tool and
permission policies across four baselines remains Stage 2 work.
