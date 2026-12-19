# Stage 1 local pilot, December 19, 2026

## Reproduce on Windows x64

From the repository root, use Python 3.11+ with SQLite. The first run
downloads a Windows CPU build of llama.cpp and two Unsloth Qwen3 Q4_K_M
files (about 1.5 GB of weights in total). Downloads go to the ignored
.pilot directory. The runner checks the SHA-256 values in local.json
before extraction or use. With these files cached it needs no external
connection. No credentials or paid inference are involved.

```powershell
python -B -m unittest discover -s evaluation -v
python -B evaluation/report.py evaluation/pilot.jsonl
python -B evaluation/pilot.py .pilot/repeat.jsonl
python -B evaluation/report.py .pilot/repeat.jsonl
```

Use a new path for each run. The report checks matrix completeness and
consistent revisions. It summarizes recorded verdicts without regrading.
The trace omits raw messages and generated SQL, so exact wrong answers
cannot be reconstructed. The pilot uses its own pilot-1 schema.

## Protocol

The minimal baseline ran on Windows build 26300 with Python 3.14.3 and
a Ryzen 7 PRO 8840HS. llama.cpp b13521 used six CPU threads, one slot,
4096 context tokens, reasoning disabled, temperature zero and a 128-token
response cap. Each attempt starts a fresh conversation with a five-turn
limit and a 60-second request budget. The server stays loaded per model.
Prompt caching was requested off. No cache hit measurements were collected.
Timing starts after server readiness and includes verification. It excludes
downloads, startup, model loading and trace serialization. Model timing
includes the local HTTP round trip. Tool timing measures lookup only.

The smaller model ran first. Both models received the same shuffled order
per repeat with seeds 0 and 1. Each had access only to a read tool over
a fresh logical file set. The local server binds to loopback. The runner
does not enforce OS network isolation. The SQL verifier checks one SELECT
against three in-memory datasets per task, with restricted operations,
functions and execution limits. Lookup tasks require relevant reads and
an exact answer. The recovery task requires a missing override read first,
even though the available file list reveals it is absent.

These five original microtasks were separate from Stage 0. A preflight
exposed a verifier error requiring an unrelated manifest. The entire
preflight was excluded and both models rerun after correction. Treat
these as development fixtures from now on. Stage 2 needs fresh held-out
tasks, matched adapters for Pi, OpenCode and Loop, and a larger sample.

## Results and decision

| Model | Verified | Observed tokens | Wall seconds | Seconds per success | Five-task seconds, sample SD |
| --- | ---: | ---: | ---: | ---: | ---: |
| Qwen3 0.6B | 0/10 | 6,898 | 21.00 | undefined | 0.13 |
| Qwen3 1.7B | 4/10 | 4,886 | 39.27 | 9.82 | 0.41 |

Observed tokens sum llama.cpp prompt and completion counts across all
turns, including failed attempts. Charged tokens are unavailable. API
spend was $0. The five-task repeat times were 10.59 and 10.41 seconds
for 0.6B and 19.92 and 19.34 seconds for 1.7B. Verdicts and token counts
matched exactly across repeats. Two greedy repeats on five tasks do not
provide independent evidence of general performance.

Both models stopped after reading prod.txt without opening blue.json.
Both read the two owner files but failed the answer check. For retry,
0.6B skipped the required first read and 1.7B stopped after the missing
file. Only 1.7B passed both SQL tasks in both repeats. The 0.6B sales
query failed verification. Its stock attempts each read the unchanged
schema five times and exhausted the turn budget. Those two attempts used
3,040 of 6,898 tokens (44.1%). This is total attempt cost, not estimated
savings. No attempts timed out or failed due to infrastructure.

Investigate repeated reads in Stage 2, but defer a new mechanism.
All eight repeats of unchanged reads came from one task on one model.
A forced stop could save tokens while leaving the task unsolved. Test
whether the pattern recurs across harnesses and whether recovery improves
verified completion before proposing a change.
