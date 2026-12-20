# Real coding tasks, v0.2.0 smoke test (2026-12-19)

**Question:** can Whim, driven by a small free local model, fix a bug, edit several files, run the tests and finish?

**Spend: $0.** Everything ran in the Linux cloud development container (4 vCPU, 15 GB RAM, no GPU) with llama.cpp `b13521` (the SHA-256-pinned build from Stage 2) serving GGUF weights. No paid API, nothing run on a laptop. This is a smoke test of three tasks with one run each, not a benchmark: no success rate or speed claim below generalizes beyond these runs.

## Setup

| | |
|---|---|
| Whim | `main` at `ad6ca85` (v0.2.0), release build, `whim run --exec allow --json`, all other settings default (temperature 0, max 16 turns, max 1024 tokens per turn) |
| Model 1 | Qwen3-4B-Instruct-2507 Q4_K_M (unsloth GGUF, sha256 `3605803b…`) |
| Model 2 | Qwen3.5-9B Q4_K_M (unsloth GGUF, sha256 `03b74727…`), thinking disabled via `--chat-template-kwargs '{"enable_thinking":false}'` unless noted |
| Server | `llama-server --jinja -c 32768 -t 4` |
| Weights source | Docker Hub `ai/qwen3` and `ai/qwen3.5` OCI model artifacts (huggingface.co is not reachable from the container); blobs verified by digest |

Each run starts from a fresh git copy of the fixture. Grading uses the visible tests plus hidden oracle tests the model never saw ([oracles/](oracles/)).

## Tasks

| Task | Fixture | Prompt (abridged) | What it takes |
|---|---|---|---|
| A, Python bug fix | [a_pricing](fixtures/a_pricing) | "The tests are failing (`python3 -m pytest -q`). Fix the bug in the source, not the tests." | Failing test is in `order.py`, but the bug is the tier order in `discounts.py`: read two modules, find the cause |
| B, multi-file feature | [b_textstats](fixtures/b_textstats) | "Add `--top N`: implement `top_words` in `stats.py`, wire it into `cli.py`, add tests, run pytest." | Edit three files without breaking existing behavior |
| C, Rust bug fix | [c_duration](fixtures/c_duration) | "`cargo test` fails. Fix the bug in `src/lib.rs` and run `cargo test`." | Spot `current + d` instead of `current * 10 + d` |

Full prompts are in [batch.sh](batch.sh).

## Results

| Run | Status | Visible tests | Hidden oracle | Ran tests itself? | Turns | Tool calls | Wall time |
|---|---|---|---|---|---|---|---|
| A, 4B | truncated | fail | fail | no | 5 | 4 | 222 s |
| B, 4B | completed (false claim of success) | 4 of 5 fail | 2 of 5 fail | no | 7 | 10 | 347 s |
| C, 4B | completed | pass | pass | no | 3 | 2 | 297 s |
| A, 9B | completed | pass | pass | yes | 13 | 13 | 597 s |
| B, 9B | completed | pass | pass | yes | 10 | 11 | 676 s |
| C, 9B | completed | pass | pass | yes | 5 | 4 | 247 s |

**Qwen3.5 9B: 3 of 3 tasks done and verified, with minimal diffs** (task C: a one-line change). **Qwen3 4B: 1 of 3.** Traces are in [traces/](traces/).

What went wrong with the 4B model (model behavior, not Whim defects):
- It never called `exec` in any task, despite being told how to run the tests, so it never verified anything.
- Task A: it read the test and `order.py`, never opened `discounts.py`, then fell into a verbatim repetition loop at temperature 0 until it hit `max_tokens` (about 180 s of generated text).
- Task B: it rewrote `stats.py` wholesale (dropping the apostrophe from the word regex), replaced the existing `--lines` option instead of adding `--top`, dropped `return 0`, and then reported success.
- Task C: the fix was correct but needlessly rewrote the loop with byte-length indexing over `chars().nth(i)`, which would panic on non-ASCII input.

What Whim did right in these runs: tool calls parsed cleanly every time, no loop-guard false positives, no crashes, and edits were exact. The llama.cpp prefix cache did most of the prompt work: over the three 9B runs, 72,016 of 78,502 prompt tokens (92%) were reported as cache hits (`cache_n`) rather than evaluated. That is a property of these runs with append-only history; it is not a comparison against anything.

## Whim defect found and fixed

**Thinking models: empty final answer.** With Qwen3.5 9B in its default thinking mode (run `ct`), task C was fixed and verified, but `whim run` reported `completed` with an **empty `final_answer`** and printed nothing. Replaying the last request showed why: llama.cpp streamed the model's entire final message as `reasoning_content` deltas with empty `content`, and Whim ignored reasoning fields entirely.

Fix (this PR): the provider now assembles `reasoning_content` (llama.cpp, DeepSeek-style) and `reasoning` (vLLM, Ollama, OpenRouter) into `ModelResponse.reasoning`, counted against the response size limit but never sent back to the model. When a turn ends with no tool calls, no content and finished reasoning, that text becomes the final answer, is shown to the user, and is recorded as an `answer_from_reasoning` event. Reasoning cut off by `max_tokens` is not treated as an answer; the stop reason now says the model ran out of tokens while still reasoning. After the fix, the same run (`ct2`) ends with the model's summary as its answer.

Review follow-up: because a reasoning channel can hold unfinished internal deliberation rather than an answer, the fallback is a setting (`--reasoning-answer on|off`, `reasoning_answer` in the config file). It defaults to on only for loopback (local) servers and off for hosted endpoints, and the library default is off. When it is used, the user sees a notice and `--json` output sets `answer_from_reasoning: true`. When it is off, the reasoning is not shown, and a notice says the model answered only there. Regression tests: `tests/agent.rs` (`final_answer_falls_back_to_reasoning_when_content_is_empty`, `reasoning_cut_off_by_max_tokens_is_not_an_answer`, `content_wins_over_reasoning`) and `tests/provider_http.rs` (`streaming_reasoning_content_is_assembled_but_not_shown`, `non_streaming_reasoning_field_variants`).

## Not fixed, worth considering

- **No progress indicator while a thinking model reasons.** Reasoning is not displayed, so the interactive UI is silent during that time.
- **Prefix-cache loss after thinking turns.** In `ct`, the request after a thinking turn re-evaluated more of the prompt than in non-thinking runs, presumably because the server's cached tokens included reasoning that Whim does not send back. Not measured carefully.
- **Repetition loops at temperature 0** (task A, 4B) burn the whole `max_tokens` budget. Whim could detect a repeating stream and stop early, or default to the model vendor's recommended sampling; neither was tried.
- **Completion is self-reported.** In task B the 4B model claimed success without running anything. Whim has no notion of a verification step.

## Reproducing

[run.sh](run.sh), [batch.sh](batch.sh), [grade.sh](grade.sh) and [trace.sh](trace.sh) are the exact scripts used; they assume the scratch layout `/opt/whimtest/{fixtures,oracles,runs}` and a model server on `127.0.0.1:8080`.
