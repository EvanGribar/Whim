# Stage 2 Local Harness Research Report, December 19, 2026

**API spend: $0.** All measurements were executed locally on Windows 11 / WSL2 Ubuntu with pinned open-source binaries and SHA-256-verified GGUF weights. No production harness code was written, no permanent implementation language was selected, and no speculative optimizations were implemented.

> **Early stop disclosure:** The final `Qwen3-4B-Instruct-2507` KV-cached run was stopped after **16 of 18** attempts at the user's request because sustained CPU inference was heating the laptop. The remaining 2 attempts (`minimal/feature-01`, `loop/retrieve-01`) were not run. All completed attempts—including failures and the partial cold `1.7B` run—are preserved verbatim and reported below.

---

## 1. Audit of Stage 1 (`evaluation/pilot.py`, `oracles.py`, `report.py`, `pilot.jsonl`)

All 20 rows in [pilot.jsonl](pilot.jsonl) were checked directly: unique `run_id`s (20/20), matching `task_revision` (`fc29e98b...`), and matching `harness.version` (`92f68b74...`). However, Stage 1 had concrete methodological and instrumentation flaws:

1. **Contradictory task prompt (`retry`)**: `pilot.py` appended `"Available files: defaults.ini"` to the user prompt, explicitly revealing `override.txt` did not exist, yet `required_reads("retry", reads)` failed unless `reads[:2] == ["override.txt", "defaults.ini"]`.
2. **Cumulative prefix re-counting in token totals**: On `0.6B` `stock`, `input` tokens were `[194, 239, 284, 329, 374]` (+45/turn). Summing `prompt_tokens` across 5 turns counted the 194-token initial prompt **five times** (970 tokens). Stage 1 did not separate *unique context growth*, *cumulative prompt tokens presented*, and *uncached tokens evaluated (`timings.prompt_n`)*.
3. **Unverified cache flag**: `cache_prompt=False` was requested, but `llama.cpp`'s `timings.cache_n` was never logged to confirm caching was actually off.
4. **Missing raw outputs**: Raw assistant text, tool arguments, and generated SQL were omitted from `pilot.jsonl`, making `owner` and `sales` `wrong_answer` verdicts impossible to diagnose post-hoc (e.g., 1.7B `owner` returned 15 tokens—likely a prose sentence wrapping the email—failing exact match).
5. **Non-competitive baseline & tiny models**: Stage 1 tested only a custom 100-line `minimal` loop on `0.6B` (0/10) and `1.7B` (4/10), with greedy deterministic repeats (`temperature=0`, identical outputs across seeds 0 and 1) and no peak RSS tracking.

---

## 2. Pinned Real Competitor Harnesses (Zero Reimplementations)

All competitor baselines were executed via their real, pinned release binaries in WSL2 Ubuntu (Linux x64) wired through a transparent loopback recording proxy ([proxy.py](s2/proxy.py)) to `llama-server` (`b13521`, CPU x64 + `libgomp1`):

| Harness | Pinned Version | Binary / Package | Startup (No Model) | Peak RSS (No Model) | System Prompt | Tool Count | Tool Schema Size | Total 1st Payload | Extra Background LLM Calls |
|---|---|---|---:|---:|---:|---:|---:|---:|---|
| **Minimal** | `stage2-minimal-v1` | [runner.py](s2/runner.py) | <10 ms | in-process | 110 chars | 3 (`read`, `write`, `bash`) | 692 chars | ~800 B | 0 |
| **Pi** | `1.10.0` | `@earendil-works/pi-coding-agent` | 1.06 s | 122.0 MiB | 2,360 chars | 4 (`read`, `bash`, `edit`, `write`) | 2,956 chars | 5,471 B | 0 |
| **Loop** | `0.7.2` | `soketlabs/loop` (Rust) | **0.10 s** | **27.5 MiB** | **876 chars** | 8 (`read`, `grep`, `glob`, `ls`, `write`, `edit`, `bash`, `todo`) | **6,372 chars** (88%) | 7,212 B | 0 |
| **OpenCode** | `2.6.4` | `@opencode/cli-linux-x64` | 3.16 s | 492.4 MiB | **12,173 chars** | **12** (`edit`, `glob`, `grep`, `question`, `read`, `shell`, `skill`, `subagent`, `webfetch`, `websearch`, `write`, `execute`) | **14,194 chars** | **26,367 B** | **1 title call** (1,806 sys chars, 2,114 B) |

The recording proxy enforced identical `temperature=0`, `seed`, `max_tokens`, and `cache_prompt` across harnesses, handled both SSE streaming and JSON responses, and recorded `timings.cache_n`, `timings.prompt_n`, `usage.prompt_tokens`, `usage.completion_tokens`, tool calls, and truncated assistant outputs. Peak harness RSS was captured via `os.wait4` (`ru_maxrss`).

---

## 3. Local Models & Hardware Constraints

Host: Ryzen 7 PRO 8840HS (8C/16T Zen 4), Radeon 780M iGPU (shared memory), 64 GB physical RAM (WSL2 exposes 29 GiB RAM + 8 GiB swap). Inference ran CPU-only (`-ngl 0 -t 8 -c 16384 -np 1 --reasoning off --jinja -cram 0`).

- **`Qwen3-0.6B-Q4_K_M`** (`ac2d9771...`): retained from Stage 1 for reference; not re-run in Stage 2 after scoring 0/10 in Stage 1.
- **`Qwen3-1.7B-Q4_K_M`** (`b139949c...`, ~3.6 GiB server RSS): tested cold (`cache_prompt=False`) in [traces_1.7b_cold.jsonl](s2/traces_1.7b_cold.jsonl) (7 attempts) and [calibration](../.pilot/s2_cal_1.7b.jsonl) (4 attempts).
- **`Qwen3-4B-Instruct-2507-Q4_K_M`** (`3605803b...`, ~6.6 GiB server RSS, non-thinking Instruct): tested with KV prefix caching (`cache_prompt=True`) in [traces_4b_kv.jsonl](s2/traces_4b_kv.jsonl) (16/18 attempts).

---

## 4. Fresh Held-Out Stage 2 Tasks

[tasks.py](s2/tasks.py) defines **12 fresh held-out tasks** (2 per category: `explore`, `bugfix`, `feature`, `tool`, `retrieve`, `recover`), completely disjoint from Stage 0 and Stage 1. Every task materializes into an isolated temporary workspace and is graded by an independent private verifier outside the agent. [test_tasks.py](s2/test_tasks.py) confirmed all 12 tasks fail initially and pass with their reference solutions (`Ran 1 test in 1.479s — OK`).

The live runs used the 6-task balanced subset (`explore-01`, `bugfix-01`, `feature-01`, `tool-01`, `retrieve-01`, `recover-01` — one per category).

---

## 5. Measured Results

### A. `Qwen3-4B-Instruct-2507-Q4_K_M`, KV Prefix Caching Enabled (`traces_4b_kv.jsonl`, 16/18 runs)

| Harness | Pass | Total Tokens | Tokens / Pass | 1st Agent Turn In | Avg Context Growth | Avg Turns | Tool Calls | Repeated Reads | Wall (s) | Peak RSS (MiB) | `cache_n` Sum | Failures |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `minimal` | 2/5 | 10,050 | **5,025** | **330** | 273 | 3.60 | 17 | **0** | **133.4** | in-process | 7,021 | `wrong_answer`: 3 |
| `pi` `1.10.0` | 2/6 | 37,670 | 18,835 | 1,402 | 368 | 3.67 | 21 | **0** | 396.0 | 128.9 | 26,444 | `wrong_answer`: 4 |
| `loop` `0.7.2` | 1/5 | 42,223 | 42,223 | 2,055 | 334 | 3.60 | 13 | **0** | 434.7 | **41.3** | 29,276 | `wrong_answer`: 3, `missing_artifact`: 1 |

Per-task outcomes (`4b`, KV-cached):
- **`bugfix-01`**: `loop` **PASS** (3t, 7,296 tok), `minimal` fail (assert fail), `pi` fail (assert fail).
- **`explore-01`**: all 3 fail (`minimal` returned `api.base.internal:8080` without reading `config/prod.json`; `pi` & `loop` stopped early).
- **`feature-01`**: `loop` fail, `pi` fail (`minimal` not run).
- **`recover-01`**: `minimal` **PASS** (5t, 3,501 tok), `pi` **PASS** (4t, 6,340 tok), `loop` fail (6t, never ran `python3 test_app.py`).
- **`retrieve-01`**: `minimal` fail **format mismatch** (found exact right answer `/v1/legacy-auth -> /v2/token` wrapped in prose), `pi` fail (7t, 12,002 tok, 6 consecutive bash grep/find variations without matching), `loop` not run.
- **`tool-01`**: `minimal` **PASS** (4t, 1,984 tok), `pi` **PASS** (2t, 2,974 tok), `loop` fail (`missing_artifact`, claimed no access to `summarize.py` on turn 0 with 0 tool calls).

### B. `Qwen3-1.7B-Q4_K_M`, Cold Prompt (`traces_1.7b_cold.jsonl`, 7 partial runs)

| Harness | Pass | Total Tokens | 1st Agent Turn In | Avg Turns | Tool Calls | Repeated Reads | Wall (s) | Peak RSS (MiB) | `cache_n` Sum | Failures |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `minimal` | 0/2 | 1,328 | 339 | 1.50 | 2 | 0 | 15.8 | in-process | 0 | `wrong_answer`: 2 |
| `pi` `1.10.0` | 0/1 | 4,838 | 1,412 | 3.00 | 2 | 0 | 41.9 | 119.3 | 0 | `wrong_answer`: 1 |
| `loop` `0.7.2` | 0/1 | 17,698 | 2,053 | 6.00 | 6 | 0 | 165.4 | 42.1 | 0 | `turn_limit`: 1 |
| `opencode` `2.6.4` | 0/3 | 20,802* | **6,210** | 2.00 | **0** | 0 | 285.2 | **496.0** | 0 | `wrong_answer`: 3 |

*\*Includes 3 unrequested title-generation LLM calls totaling 1,471 tokens (`tool_count=0`, `system_chars=1,806`).*

---

## 6. Key Findings: Model Limitations vs Harness-Induced Inefficiencies

1. **Negative finding — Stage 1's repeated-read pattern did NOT recur.** Across **all 27 Stage 2 runs** (16 `4b` + 7 `1.7b` cold + 4 calibration), **repeated unchanged file reads = 0**. Prematurely building read-deduplication would have targeted a non-bottleneck.
2. **Real harness-induced inefficiency #1 — Static prompt & tool-schema bloat dominates local cost and breaks small models.**
   - Compared to `minimal` (330 tok/turn), Pi sends **4.2×** more fixed prompt tokens (1,402), Loop sends **6.2×** (2,055 — **88% of which is its 8 tool schemas** despite having a compact 876-char system prompt!), and OpenCode sends **18.8×** (6,210) plus a hidden ~485-token title call.
   - Worse: on `Qwen3-1.7B`, OpenCode's 6.2k-token prompt caused **0 tool calls on 3/3 tasks** (asking the user to paste file contents), while Pi (1.4k) and Loop (2.0k) both invoked tools normally.
3. **Real harness-induced inefficiency #2 — Background auxiliary LLM calls thrash single-slot local servers.**
   - OpenCode fires an unrequested title-generation call before every task (`tool_count=0`). On single-slot `llama-server -np 1`, this adds latency, spends tokens, and can evict the KV prefix cache.
4. **Real harness-induced inefficiency #3 — Unbounded identical-action / low-yield retry loops (NOT read loops).**
   - On `1.7b` `loop/recover-01`, Loop allowed **3 consecutive identical failed `edit` calls** on `app.py` (9,865 tokens / 95.5 s wasted on turns 3–5).
   - On `4b` `pi/retrieve-01`, Pi allowed **6 consecutive `bash` grep/find variations** that failed to find `docs/migrations/2025-auth.md` (12,002 tokens / 70.3 s).
5. **Memory/startup comparison**: Loop (`0.7.2`, Rust) is remarkably light (**0.10 s startup, 41.3 MiB peak RSS** vs Pi's 128.9 MiB and OpenCode's 496.0 MiB). That proves high-capability harnesses do not *need* ~500 MiB RAM—Loop's overhead is in its **tool schemas**, not its runtime.
6. **Model limitations**: Even `Qwen3-4B-Instruct-2507` still made clear reasoning errors across harnesses (e.g., skipping `config/prod.json` in `explore-01`, refusing `tool-01` in `loop`, failing boundary/empty-dict assertions in `bugfix-01`/`feature-01`).

---

## 7. Ranked Architectural Opportunities (Before Building Whim)

| Rank | Opportunity | Measured Evidence | Feasibility | Security / Feature Impact | Existing Harnesses Solve It? |
|---:|---|---|---|---|---|
| **1** | **Compact / progressive tool-schema loading** (expose core 3–4 tools + compact schemas; load specialized tools on demand) | Loop's 8 schemas = 88% of its 7.2 KB payload; OpenCode's 12 schemas + 12 KB prompt = 6.2k tok/turn (18.8× minimal) and broke `1.7B` tool calling completely. | High | Preserves full feature richness (MCP, web, subagents) without paying the schema tax on every turn; reduces prompt-injection surface. | **Partially** (Pi keeps 4 core tools by default; Loop and OpenCode send 8–12 full schemas). |
| **2** | **Disable / defer auxiliary LLM calls on local single-slot backends** | OpenCode spent ~485 tokens & ~3.2 s/task on an unrequested title call before task execution. | High | Zero loss of core coding capability; prevents KV-cache eviction on `-np 1`. | **No** (OpenCode runs title generation by default; Pi and Loop do not). |
| **3** | **Identical-action & low-yield loop breaker** (detect repeated identical failed edits or fruitless search streaks, inject a short nudge or stop) | `1.7b` `loop/recover-01`: 3× identical failed `edit` (9,865 tok). `4b` `pi/retrieve-01`: 6× failing grep/find (12,002 tok). | Medium | Safe, reversible; must be a *nudge/escalation*, not a silent truncation, to avoid hurting pass rate. | **No** (observed directly in both Loop 0.7.2 and Pi 1.10.0). |
| **4** | **Lightweight native runtime (low startup & RSS)** | Loop 0.7.2: 0.10 s / 41.3 MiB vs Pi 1.06 s / 128.9 MiB vs OpenCode 3.16 s / 496.0 MiB. | Medium–High | Keeps RAM headroom for local model weights on laptops/integrated GPUs. | **Yes** (Loop already achieves ~41 MiB). |
| **5** | **Repeated-read deduplication (deprioritized)** | **0/27** Stage 2 runs had a repeated unchanged file read. | High | Low measured impact on capable models; defer unless it appears on larger suites. | **Not needed yet**. |

**Recommendation:** Do **not** build a production harness yet purely to chase repeated reads. The strongest defensible architectural thesis emerging from Stage 2 is a **low-overhead, local-first runtime (like Loop's RSS/startup profile) paired with compact, on-demand tool-schema exposure (beating Pi/Loop/OpenCode's fixed prompt tax on small local models), zero unrequested background LLM calls, and a lightweight failed-action loop breaker**. Next step before committing to implementation: repeat this suite with fewer thermal demands (e.g., on a desktop/GPU backend or smaller batch) to finish the missing 2/18 `4b` runs and add `explore-02..recover-02` + `opencode` KV-cached measurements.

---

## 8. Reproduce

```powershell
# Verify all 12 held-out task oracles (CPU-light, <2 s)
python -B -m unittest discover -s evaluation/s2 -v

# Re-analyze preserved Stage 2 traces (instant, zero inference)
python -B evaluation/s2/analyze.py --allow-partial evaluation/s2/traces_4b_kv.jsonl
python -B evaluation/s2/analyze.py --allow-partial evaluation/s2/traces_1.7b_cold.jsonl
```

To re-run live inference in WSL2 (requires `~/.cache/whim2` binaries & GGUF models):

```bash
python3 -B /mnt/c/Users/evang/Whim/evaluation/s2/runner.py \
  --models 4b --harnesses minimal,pi,loop \
  --tasks explore-01,bugfix-01,feature-01,tool-01,retrieve-01,recover-01 \
  --repeats 1 --max-turns 8 --max-tokens 512 --timeout 240 \
  --cache-prompt --output /tmp/whim_s2_repeat.jsonl
```
