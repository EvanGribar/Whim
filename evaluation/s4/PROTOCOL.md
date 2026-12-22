# Stage 4 protocol (written before any Stage 4 run, 2026-12-21)

Stage 3 is saturated (Whim 30/30, OpenCode 26/30), so it can no longer separate agents on success. Stage 3 stays as a **regression suite**: it is re-run to catch regressions, and no change is tuned against it.

Stage 4 asks harder questions on tasks no agent has been developed against, with more models and more baselines.

## Task sets

- **dev** (`tasks/dev`): used freely while developing Whim. Results on dev are never reported as evidence of capability, only as defect discovery.
- **holdout** (`tasks/holdout`): written in the same commit as this protocol, before any Whim change made in Stage 4. Their SHA-256 manifest is in `HOLDOUT.sha256`. Holdout tasks are not run, read for tuning, or debugged against until the Whim commit under test is frozen. Each holdout result is reported, including failures, with the Whim commit it ran.
- Every task is self-authored for this stage, so no model can have seen it in pretraining. Categories (each set covers all of them): bug in a larger repository from a user-level symptom, multi-file change, ambiguous requirement with an issue description, debugging from a large log (context pressure), long multi-step session, cross-file refactor, exact-answer exploration in a large tree, and a Rust bug in a snapshot of a real project.
- No task-specific logic may enter Whim. A Whim change needs a reason that holds across tasks and models (a defect seen in traces, or published evidence), and a regression test.

## Grading

Graded after the agent exits, outside the agent, by hidden tests or exact answers the agent never sees. Original tests are restored before grading, so editing tests cannot pass a task. Four outcomes are recorded separately for every attempt:

1. **correct**: the independent grader passed.
2. **terminated cleanly**: the agent exited by itself with a final answer (not timeout, crash, turn cap or provider error).
3. **verification accuracy** (Whim only): Whim's `verified/unverified/failed/no_changes` label against the grade.
4. **recovery**: per attempt, counts of malformed or cut-off tool calls, tool errors, and whether the attempt still finished and passed after each.

## Equal conditions

All agents go through the Stage 2 recording proxy, which forces the same temperature, seed (= attempt index), `max_tokens`, `cache_prompt` and model-call cap for every request. Same machine, same model file, same wall-clock limit, same permissions (all agents may run commands and edit files without prompts), fresh temporary git workspace per attempt, shuffled order. Each agent runs with its own default prompt and tools; only provider settings are configured.

Output budgets: every comparison states its `max_tokens`. The primary budget and the second budget are set in the amendments below.

## Infrastructure failures and exclusions (fixed before running)

An attempt is **excluded and rerun once** only if one of these holds, and the excluded row is kept in a separate `*-excluded.jsonl` file:

- the model server crashed or was not ready (process exited, or `/health` not OK) during the attempt;
- the proxy returned 502/504 for a request that never reached the model server, before the agent's first model reply;
- the grader crashed for a reason unrelated to the workspace (for example missing toolchain), verified by grading the untouched fixture;
- the host ran out of disk or memory (OOM kill of the server or proxy).

Everything else counts against the agent, including timeouts, turn-cap hits, malformed tool calls, provider errors that the agent caused (for example by replaying invalid history), crashes and empty answers. A second infrastructure failure on the rerun is reported as such and the cell is left empty, not filled.

## Measurements per attempt

Pass, termination, wall time, model calls, prompt and output tokens, prompt tokens actually evaluated by the server (after prefix cache), agent CPU time (user+system from `wait4`), agent peak RSS, cut-off/malformed tool calls, tool errors, Whim's verification label. Tokens per **passed** attempt is reported, not only per attempt.

## Reporting

Pass rates with 95% Wilson intervals, paired comparisons on (task, attempt) with an exact McNemar test, per-category breakdown and a failure-mode table. With the sample sizes possible on a 4-vCPU CPU-only machine, differences of a few attempts are reported as inconclusive. No performance claim without a measurement.

## Amendments (all made before any holdout run)

- **2026-12-22, output budget.** The primary `max_tokens` is now 4096, and 1024 is the second budget, run on a subset. Reason: in the first dev run at 1024, Qwen3.5 9B rewrote ordinary 100-line files and was cut off three times in a row, so the budget decided the attempt rather than the agent. The runner sets the budget explicitly for every agent, so Whim's retry with a raised default limit is off in all comparisons.
- **2026-12-22, time.** Comparison runs are serial, with one model server and one attempt at a time. The first dev run shared one server between four jobs and two attempts hit the time limit for that reason alone. Speed on this shared host also drifts by about 2x over hours, so agents are interleaved within each repeat, and tokens and model calls are the primary efficiency measures; wall time is secondary.
- **2026-12-22, models.** gpt-oss 20B (a reasoning model) is added as a main model next to Qwen3.5 9B, because it fits in memory here and runs at about 7 tokens/s.
- **2026-12-22, freeze.** The Whim commit under test is `7df7e9e`. Holdout runs start after this line was committed. gpt-oss 20B runs first, one attempt per task and agent (Whim, OpenCode, Pi), 4096 output tokens, 2700 s per attempt; more repeats and models follow as time allows, in that order. An attempt interrupted because the host container restarted counts as an infrastructure failure and is rerun.
- **2026-12-22, paused.** The comparison is paused until Whim itself is further along. One holdout attempt had finished (Pi on `h-window-formats`, passed, in `results/holdout-gptoss.jsonl`); one more was running and was stopped unfinished. No holdout trace was read, and the holdout stays sealed: nothing may be tuned on it. Whim has changed since the frozen commit, so resuming means freezing a new commit, recording it here, and running every agent again; the finished attempt is then kept as a record and not counted. The `results/dev*.jsonl` files are development runs and support no comparison.
