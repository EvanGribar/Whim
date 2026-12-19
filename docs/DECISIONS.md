# Decision log (research proposal)

## Accepted direction

- **D-001 Local runtime:** the application, control-plane, state, tools and core functionality run locally with zero required developer hosting. "Local" describes where Whim runs, not which models it prefers (see D-009). Offline functionality requires separately available local inference and downloaded dependencies.
- **D-002 Feature-rich destination:** do not intentionally strip important capabilities simply to win token, RAM or latency benchmarks. Pay overhead only for capabilities used.
- **D-003 Measured task quality:** verified task completion takes precedence over headline efficiency. Compare same models and same task/permissions protocols.
- **D-004 Scope discipline:** start with reproducible competitor benchmarks and one tested architectural mechanism, not a full replacement implementation.
- **D-005 Solo developer comprehensibility:** architectural complexity needs evidence; do not adopt esoteric infrastructure simply because AI coding tools can generate it.
- **D-006 Reuse prior art:** inspect existing research/implementations and licensing before new code. An upstream extension remains an acceptable outcome.
- **D-007 User autonomy:** no mandatory accounts, tracking or dependency on Whim-operated servers.
- **D-008 Implementation language: Rust (owner decision, 2026-12-19).** The Python v0.1.0 runtime from PR #2 (commit `5d54291`) was rewritten in Rust as a single static binary. This was the project owner's call, not the outcome of a profiling result; the only measurements taken so far are startup time and peak RSS of `whim tools` (see README), which say nothing about agent task performance. The Python code remains in git history. Dependencies are kept to established crates with a clear job (serde_json, ureq+rustls, regex, ignore, globset, tempfile, ctrlc, libc).

- **D-009 Provider neutrality (owner decision, 2026-12-19):** Whim is not local-models-first. Hosted APIs (OpenAI, OpenRouter, other OpenAI-compatible services) and local servers (llama.cpp, Ollama, LM Studio, vLLM) are equal, first-class providers. Docs, presets and defaults should not steer users toward either. Some current code defaults (the `llamacpp` fallback preset, a 12,288-token context budget, 1,024 max tokens) date from the small-local-model research phase and are documented as such, not as recommendations.

## Unresolved / must not be advertised as decided

- Which benchmark tasks, local-model hardware and paid API budget.
- Whether the initial implementation is a standalone harness or a proven upstream extension.
- State store and event protocol.
- OS sandboxing approach, especially Windows.
- Model adapter/provider combinations and caching behavior.
- Licensing and contribution policy.
- Whether Whim remains the permanent project/product name.
- Whether an efficiency gain generalizes across both local and frontier models.

## Explicitly rejected shortcuts

- “World's best” without comparative evidence.
- 100× claims without like-for-like workload and independently repeatable measurements.
- New programming language/runtime solely for low idle RSS.
- Benchmark wins achieved by truncation, unsafe permissions, skipped testing, shortened task limits or failure exclusion.
- Forced multi-agent systems, cloud backends, hosted inference or mandatory subscriptions.
- Massive initial architecture absent a demonstrated bottleneck.

## Review trigger

Reconsider these decisions when a validated, reproducible experimental result contradicts them, not simply because a new project trend appears.
