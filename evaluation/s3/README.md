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

## Defects found in Whim

1. **A malformed tool call from the model ended the run.** In one attempt (`feature-01`), the model's tool-call arguments were cut off mid-string. llama.cpp answered with HTTP 500 ("Failed to parse tool call arguments as JSON"), and Whim stopped with `provider_error`. The work was already done, so the attempt passed, but an agent should recover: tell the model its last call was malformed and let it retry. Not fixed yet.
2. **Wrong-directory search** (above): a draft fix makes an empty search in a subdirectory also report matches elsewhere in the workspace. Not built or measured yet.
3. Answer format: see PR #9.

## Caveats

- Two attempts per task at temperature 0.7. Enough to see large cost differences, not enough to rank success rates.
- One model (9B, thinking off), CPU only. Faster hardware or a hosted model changes the absolute times, and possibly the ratios.
- Memory is the peak RSS of the agent process from `wait4()`, which also counts test commands the agent ran and waited for. That explains Whim's 124 MiB maximum. Agent **CPU time was not recorded** in this run. The runner now records it (`harness_cpu_s`) for the next one. The model server's work is shown through the token counts and wall time, because both agents share it.
- OpenCode tried to reach `models.opencode.ai` at startup. The container blocks that host. It ran normally with the configured local provider, but it is a difference from a networked install.
- OpenCode's default prompt is much larger (Stage 2 measured a 26 KB first request versus about 3 KB for Whim). Most of the token difference comes from that and from resending it on every call. llama.cpp's prefix cache absorbs much of it, which is why "prompt tokens evaluated" differs less than total tokens.

## Next

- Fix defect 1 (recover from a malformed tool call), measure the wrong-directory hint, and rerun with PR #9 included.
- Add harder tasks: the current set is mostly small, and both agents pass most of it.
- Record agent CPU time, and add a second baseline (Pi or Aider) and a second model.
