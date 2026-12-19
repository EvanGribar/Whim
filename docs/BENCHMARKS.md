# Evaluation protocol and first experiment

**Do not use benchmark numbers as marketing until independently repeatable.** The primary goal is verified user value, not minimizing process RAM or token count in isolation.

## Scorecard metrics

**Primary:** verified task pass rate, **charged tokens per successful task** (with failures included in the aggregate economics), and end-to-end wall-clock time *per verified success*. Also report total spent and total task attempts.

**Secondary:** prompt input tokens, cache read/write tokens, output/reasoning tokens if provider exposes them, tool calls, unnecessary retries, tool failure rate, context truncation events, model latency, total tool time, peak RSS of agent process (excluding or separately including model runtime), startup p50/p95, permissions violations, crash/resume integrity, and user-visible quality.

The ratio “total tokens / successful tasks” is valid only with identical task sets and an explicit convention for zero passes. Report both mean/median per-task consumption and pass rate; do not condition away failed runs.

## Baseline matrix

| Dimension | Required |
|---|---|
| Harnesses | Pi, OpenCode, Loop and a minimal tool loop; later Codex, Goose, Whim |
| Models | At least 2 models (one capable local option if hardware allows; one provider model if explicitly budgeted). Same exact model version per comparison |
| Tasks | Initially 20–30 held-out tasks in multiple categories; use 3+ paired repeats/task/config where budget permits |
| Categories | Fix small bugs, change code under tests, repo exploration, controlled shell/tool actions, recovery from failed commands, security scenarios |
| Constraints | Same repo checkout, dependencies, hardware, wall/turn/token limits, permission policy, relevant tools, network policy |
| Evidence | Full config, exact commit SHA, task ID, verifier version, model version, immutable trace and usage source |

**Budget warning:** 20 tasks × 2 models × 4 harnesses × 3 runs = **480 runs**, which may be expensive if cloud inference is used. Use a staged funnel (below), run low-cost local experiments first, and never spend outside a fixed budget without approval.

## Staged, affordable experiment plan

**Stage 0 — protocol, $0 API spend:** build a trace schema and synthetic deterministic tool workloads; test replay, instrumentation and permissions without model calls. Fix comparability problems here.

**Stage 1 — pilot:** 5–10 held-out real tasks, 1–2 model/harness pairings, fixed local inference where available. Validate tasks have real oracle/verifiers and measure variance. Do not announce winners.

**Stage 2 — controlled comparison:** 20–30 balanced tasks, at least two models, repeated paired runs; randomize harness order and ensure no hidden reuse of task artifacts. Publish failures and abstentions.

**Stage 3 — independently recognizable benchmark:** Harbor/Terminal-Bench with pinned release, and later an audited coding benchmark (SWE-bench). Map task limitations, platform requirements and evaluation fees. Avoid cherry-picked public training contamination.

**Stage 4 — external reproducibility:** another machine/maintainer repeats selected trials with exact versions and private held-out tasks.

## Exact trace record (draft schema)

```json
{
  "schema_version": 1,
  "run_id": "opaque-id",
  "task_id": "holdout-001",
  "task_revision": "sha256-or-git-sha",
  "harness": {"name": "pi", "version": "exact-tag", "commit": "sha"},
  "model": {"provider": "local-or-byo", "id": "exact-model", "settings": {}},
  "environment": {"os": "version", "cpu": "model", "ram_bytes": 0, "offline": true},
  "policy": {"max_turns": 50, "timeout_seconds": 900, "network": "blocked"},
  "usage": {"input_tokens": null, "output_tokens": null, "cache_read_tokens": null, "cache_write_tokens": null, "source": "provider-or-estimate"},
  "timing": {"wall_ms": 0, "model_ms": 0, "tool_ms": 0},
  "tools": {"calls": 0, "failures": 0},
  "verdict": {"status": "pass-fail-infra-unknown", "verifier": "pinned-version"},
  "artifact_paths": [],
  "trace_file": "path-or-hash"
}
```

Use null for unavailable usage fields; never fabricate zeros. Secrets and private file contents require redaction/encryption. Trace replays should record *what occurred* without automatically re-executing side effects.

## Fairness safeguards

1. Same exact model/version and identical inference settings per paired comparison (including hidden reasoning effort where configurable).
2. Same task input files, workspace reset, tool availability and permissions. Report any adapter differences.
3. Explicit cache policy: warm/cold, provider prompt caching, on-disk indexes and precomputation cost.
4. Same maximum time/turn and retry budgets; report if one harness stops early.
5. Wall-clock measures include loading/indexing and setup unless a separate steady-state metric is clearly labeled.
6. Independent deterministic verifier; no self-reported “done” credit.
7. Report negative outcomes, tool errors, timeouts and infra failures separately.
8. Confidence intervals, paired pass/fail comparisons and variance rather than tiny point-estimate rankings.
9. Use held-out tasks *not* used to design/tune the policy and disclose experiment selection.
10. Reproduce claimed differences on Windows (primary local target), plus Linux and macOS where possible.

## Feature-heavy regression suite

Benchmarks must also verify capabilities **work**, not merely exist: resume after interruption; diff correctness; permission denial; disabled-network offline run; many registered MCP tools without discovery misses; streaming and cancellation; valid structured tool calls; local model with no user account; non-interactive CLI; plugin crash isolation; subagent isolation when introduced; logs accurately disclose cost.

Track results for each capability with test coverage and status; never trade away major functionality for headline efficiency.

## Statistical and success gates

A first viable direction needs a repeatable **non-regression on task pass rate** and a practical improvement in total cost/success or time/success on held-out tests. A 50% savings goal is exploratory, not required to continue; a seemingly smaller but robust improvement can be worthwhile. Stop if confidence intervals overlap wildly, if quality degrades, or if advantages vanish against well-configured Pi.

Proposed go/no-go after first focused mechanism: evidence of >=20% median reduction in charged token consumption on relevant tasks **with no material pass-rate decline**, or an equivalent compelling latency/reliability win, repeated on two models. This is a project management threshold, not a research finding. Where task counts are too small to establish non-inferiority, label the result inconclusive.
