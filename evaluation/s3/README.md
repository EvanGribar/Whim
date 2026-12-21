# Stage 3: Whim vs. OpenCode on the same model and hardware (2026-12-20)

**Question:** with the same local model, sampling settings and machine, does Whim complete as many coding tasks as an established agent, and at what cost in time, tokens and memory?

**Spend: $0.** Everything ran in the Linux cloud development container (4 vCPU, 15 GB RAM, no GPU). No paid API and nothing on a laptop.

## Setup

| | |
|---|---|
| Model | Qwen3.5-9B Q4_K_M (Docker Hub `ai/qwen3.5:9b-q4_K_M`, sha256 `03b74727…`), thinking off |
| Server | llama.cpp `b13521` (pinned release binary), `-c 32768 -np 1 -t 4 --jinja --reasoning off` |
| Agents | **Whim** 0.2.0 at `8913458` (main + repetition stop + progress indicator; verification reporting included), `whim run --json --exec allow --max-turns 20 --max-tokens 1024`. **OpenCode 2.6.4** (pinned npm binary, as in Stage 2), `opencode run --standalone --format json --auto` |
| Fairness | Both agents talk to the model only through the Stage 2 recording proxy ([../s2/proxy.py](../s2/proxy.py)), which forces the same temperature (0.7), seed (= attempt index), `max_tokens` (1024) and `cache_prompt` on every request and caps each attempt at 20 model calls. 20-minute wall-clock limit per attempt. |
| Tasks | 15: the 12 held-out Stage 2 tasks (explore, bugfix, feature, tool use, retrieval, error recovery) and the 3 real-task fixtures (multi-module Python bug, multi-file Python feature, Rust bug). |
| Grading | Independent and outside the agent, after it exits: hidden assertions, exact answers, or the original tests plus hidden oracle tests the agent never saw. Editing the tests cannot pass a task. |
| Attempts | 2 per task per agent (60 attempts), in shuffled order, each in a fresh temporary git workspace |

Runner: [runner.py](runner.py). Summary script: [analyze.py](analyze.py). Every attempt, including every model request and tool call, is in [results/run1-qwen35-9b.jsonl](results/run1-qwen35-9b.jsonl).

## Results

| | Whim | OpenCode 2.6.4 |
|---|---:|---:|
| Attempts passed | **25 / 30 (83%)** | **25 / 30 (83%)** |
| Tasks passed at least once | 13 / 15 | 14 / 15 |
| Median wall time per attempt | **93 s** | 354 s |
| Total wall time, all 30 attempts | **114 min** | 249 min |
| Median tokens per attempt (prompt + output, all model calls) | **3,818** | 35,647 |
| Total tokens, all attempts | **329,052** | 1,363,681 |
| Tokens per passed attempt | **13,162** | 54,547 |
| Prompt tokens the server actually evaluated (after prefix cache), total | **38,787** | 221,756 |
| Output tokens, total | **20,010** | 25,893 |
| Model calls, total | **161** | 204 |
| Median peak memory of the agent process | **24 MiB** | 308 MiB |
| Attempts that hit the 20-minute limit | 1 (still passed) | 4 (3 failed) |

Paired by task and attempt: both passed 21, only Whim 4, only OpenCode 4, neither 1.

**What this shows:** on this model and machine, Whim matched OpenCode's success rate while taking about a quarter of the wall time, about a quarter of the total tokens (a tenth at the median attempt), and about a thirteenth of the memory. **What it does not show:** that Whim is "smarter". The success rates are identical, and with 30 attempts each a difference of a few attempts either way would not be meaningful. It is one model, one machine and one baseline.

### Per task (passes out of 2)

| Task | Category | Whim | OpenCode |
|---|---|---:|---:|
| bugfix-01 | bugfix | 2 | 2 |
| bugfix-02 | bugfix | 2 | 2 |
| explore-01 | explore | 0 | 1 |
| explore-02 | explore | 0 | 2 |
| feature-01 | feature | 2 | 0 |
| feature-02 | feature | 2 | 2 |
| real-a | multi-module bug | 2 | 1 |
| real-b | multi-file feature | 2 | 2 |
| real-c | Rust bug | 2 | 1 |
| recover-01 | error recovery | 2 | 2 |
| recover-02 | error recovery | 2 | 2 |
| retrieve-01 | retrieval | 1 | 2 |
| retrieve-02 | retrieval | 2 | 2 |
| tool-01 | tool use | 2 | 2 |
| tool-02 | tool use | 2 | 2 |

### Why each agent failed

**Whim (5 failures, all on "return only X" questions):**
- 3 × answer format: the model found the right answer (for example `ledger.py:apply_fee`) but wrapped it in an explanation, so the exact-answer grader failed it (`explore-02` twice, `retrieve-01` once). This has since been addressed on `main` (PR #9, "restate the answer once"), which was **not** in the binary measured here.
- 2 × wrong directory (`explore-01`): the model searched only `env/` for `prod.json`, concluded there was no override, and answered with the base config. The file was in `config/`.

**OpenCode (5 failures):** 3 × the 20-minute limit (`feature-01`, `real-a`, `real-c`), 1 × wrong feature output (`feature-01`), 1 × wrong answer (`explore-01`).

### Whim's verification label vs. the independent grade

| Whim label | Attempts | Graded pass | Graded fail |
|---|---:|---:|---:|
| `verified` | 7 | 7 | 0 |
| `unverified` | 14 | 14 | 0 |
| `no_changes` | 8 | 3 | 5 |
| (no result, killed at time limit) | 1 | 1 | 0 |

Every `verified` attempt passed the hidden grader. Most `unverified` attempts are tasks that have no test suite, so there was nothing for the model to run; they passed anyway, which is why the label says "unverified" rather than "failed". `no_changes` covers the question-answering tasks.

## Run 2 (2026-12-21): after the fixes, with CPU time

Same setup, tasks, seeds and baseline as run 1. Whim was at `cfe680e`, which adds PR #9 (answer-format restatement), PR #14 (progress indicator), the malformed-tool-call retry and the wrong-directory search hint. Raw data: [results/run2-qwen35-9b.jsonl](results/run2-qwen35-9b.jsonl).

| | Whim | OpenCode 2.6.4 |
|---|---:|---:|
| Attempts passed | **30 / 30 (100%)** | 26 / 30 (87%) |
| Tasks passed at least once | **15 / 15** | 15 / 15 |
| Median wall time per attempt | **83 s** | 305 s |
| Total wall time, all 30 attempts | **95 min** | 210 min |
| Median tokens per attempt | **4,694** | 30,114 |
| Total tokens, all attempts | **372,409** | 1,223,892 |
| Tokens per passed attempt | **12,413** | 47,072 |
| Prompt tokens evaluated by the server, total | **38,228** | 230,582 |
| Output tokens, total | **17,106** | 19,880 |
| Model calls, total | **185** | 191 |
| Agent CPU time, median per attempt | **0.10 s** | 7.41 s |
| Agent CPU time, total | **12.1 s** | 267.7 s |
| Median peak memory of the agent process | **23 MiB** | 311 MiB |
| Attempts that hit the 20-minute limit | **0** | 1 (failed) |

Paired by task and attempt: both passed 26, only Whim 4, only OpenCode 0, neither 0. OpenCode's misses: wrong answers on explore-01, explore-02 and retrieve-01 (one attempt each) and a timeout on real-b.

Whim's run-1 misses (explore-02 x2 and retrieve-01 from answer format, explore-01 x2 from searching the wrong folder) all passed this time. That fits the fixes, but at temperature 0.7 with two attempts per task it is not proof: OpenCode's pass rate also moved between runs (25 to 26) with no change to OpenCode.

Agent CPU time is user plus system time of the agent process and the commands it waited for (`wait4()`), not the model server, which both agents share.

**Excluded attempt.** The first try of Whim on retrieve-02 got HTTP 502 "timed out" from the recording proxy before its first model reply (180 s with no answer from llama.cpp; the cause was not found). Whim made no model call, so this says nothing about Whim. The attempt was rerun and passed in 32 s. The excluded line is kept in [results/run2-excluded-infra.jsonl](results/run2-excluded-infra.jsonl).

**New defect found and fixed.** In real-b attempt 1, the model's output reached the 1,024-token limit in the middle of a `write` call. Whim replayed the cut-off arguments in the conversation history, and from then on llama.cpp rejected every request with HTTP 500 "Failed to parse tool call arguments as JSON". The new retry couldn't help, because the broken JSON was in Whim's own history, so Whim stopped with `provider_error` after two retries. The work was already done and the attempt passed. Run 1's `feature-01` failure had the same cause. The fix (after this run, unmeasured): arguments that don't parse are replayed as `{}`, and the tool result tells the model that its output hit the token limit and that it should send a smaller call.

One label mismatch: Whim labelled real-b attempt 1 `failed` (the last test run it saw had failed) but it passed the hidden grader. That run ended on the error above before the model could re-run the tests.

## Defects found in Whim (run 1)

1. **A malformed tool call from the model ended the run.** In one attempt (`feature-01`), the model's tool-call arguments were cut off mid-string. llama.cpp answered with HTTP 500 ("Failed to parse tool call arguments as JSON"), and Whim stopped with `provider_error`. The work was already done, so the attempt passed, but an agent should recover: tell the model its last call was malformed and let it retry. Fixed after run 1 (retry), and the root cause fixed after run 2 (see above).
2. **Wrong-directory search** (above): a draft fix makes an empty search in a subdirectory also report matches elsewhere in the workspace. Built after run 1; see run 2.
3. Answer format: see PR #9.

## Caveats

- Two attempts per task at temperature 0.7. Enough to see large cost differences, not enough to rank success rates.
- One model (9B, thinking off), CPU only. Faster hardware or a hosted model changes the absolute times, and possibly the ratios.
- Memory is the peak RSS of the agent process from `wait4()`, which also counts test commands the agent ran and waited for. That explains Whim's 124 MiB maximum. Agent **CPU time was not recorded** in this run. The runner now records it (`harness_cpu_s`) for the next one. The model server's work is shown through the token counts and wall time, because both agents share it.
- OpenCode tried to reach `models.opencode.ai` at startup. The container blocks that host. It ran normally with the configured local provider, but it is a difference from a networked install.
- OpenCode's default prompt is much larger (Stage 2 measured a 26 KB first request versus about 3 KB for Whim). Most of the token difference comes from that and from resending it on every call. llama.cpp's prefix cache absorbs much of it, which is why "prompt tokens evaluated" differs less than total tokens.

## Next

- Measure the cut-off tool call fix (run 2's real-b).
- Add harder tasks: both agents now pass most of this set, so it no longer separates them on success.
- Add a second baseline (Pi or Aider) and a second model, and more attempts per task, before claiming any difference in success rate.
