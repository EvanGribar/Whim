# Decision log (research proposal)

## Accepted direction

- **D-001 Local-first product:** the application, control-plane, state, tools and core functionality run locally with zero required developer hosting. Optional BYO provider API is allowed, never required. Offline functionality requires separately available local inference and downloaded dependencies.
- **D-002 Feature-rich destination:** do not intentionally strip important capabilities simply to win token, RAM or latency benchmarks. Pay overhead only for capabilities used.
- **D-003 Measured task quality:** verified task completion takes precedence over headline efficiency. Compare same models and same task/permissions protocols.
- **D-004 Scope discipline:** start with reproducible competitor benchmarks and one tested architectural mechanism, not a full replacement implementation.
- **D-005 Solo developer comprehensibility:** architectural complexity needs evidence; do not adopt esoteric infrastructure simply because AI coding tools can generate it.
- **D-006 Reuse prior art:** inspect existing research/implementations and licensing before new code. An upstream extension remains an acceptable outcome.
- **D-007 User autonomy:** no mandatory accounts, tracking or dependency on Whim-operated servers.

## Unresolved / must not be advertised as decided

- Implementation language (TypeScript, Rust, hybrid).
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
