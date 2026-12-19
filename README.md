# Whim

**Research-stage proposal: a feature-rich, efficient, fully local-first AI agent harness.**

> Status: **research and design only** (December 19, 2026). This repository does not yet implement an agent. Every performance figure in this repository is either a cited external result or a proposed evaluation target, never a Whim result.

## Mission

Make a model substantially more useful **without changing the model**, through careful execution, tools, context management, verification, and recovery. Whim should combine the practical capabilities of mature agent products with low overhead; it should not win benchmarks by doing less, removing safeguards, or comparing different models.

**Local-first is non-negotiable:** install and run Whim on your own computer; no Whim-operated server, account, telemetry endpoint, subscription, or paid API required. Local inference should work completely offline with a separately installed compatible model runtime. Users may optionally bring their own cloud-model credentials. *Local application execution does not mean a remote inference API works offline.*

## Hypothesis, not a promise

1. Resource-conscious context and tool orchestration may reduce tokens, latency and repeated work, without sacrificing correctness.
2. Correctness, usability, extensibility, safety and advanced workflows are first-class product requirements, not features to remove for benchmark scores.
3. Model-specific behavior matters; no harness strategy should be assumed optimal across all model and task pairings.
4. A modular architecture can enable a broad set of features while paying runtime and token overhead only for capabilities actually used.

## Evidence and working documents

- [Research synthesis](docs/RESEARCH.md): hypotheses, external research, contradictions, and open questions.
- [Competitive landscape](docs/COMPETITIVE_LANDSCAPE.md): major projects, where their strengths overlap, and claims to verify.
- [Product specification](docs/PRODUCT_SPEC.md): user stories, full capability destination, and release criteria.
- [Architecture decision proposal](docs/ARCHITECTURE.md): event-driven core, tool boundaries, providers, context, extensibility and trade-offs.
- [Evaluation protocol](docs/BENCHMARKS.md): fair same-model benchmarks, baselines, instrumentation, gates and ablations.
- [Security and privacy](docs/SECURITY.md): threat model and local permissions/sandbox design.
- [Research-first roadmap](docs/ROADMAP.md): limited-budget validation, no premature rewrite.
- [Source register](docs/REFERENCES.md): primary sources, dates, and verification notes.
- [Decision log](docs/DECISIONS.md): accepted constraints and unresolved technical decisions.

## Definition of success

A Whim release should be able to finish realistic, verified work with:
- high task completion and robustness across multiple models and task types;
- fewer **charged tokens per verified success**, and lower wall-clock time where possible;
- rich capabilities: coding, tool discovery, MCP, skills, checkpoints, resumption, subagents, observability, permissions, headless/CLI and optional interfaces;
- excellent Windows, Linux and macOS usability;
- zero mandatory Whim infrastructure and an offline local-model path;
- auditable, reproducible benchmarks against current leading open-source harnesses.

**No arbitrary 100x or 50% claim.** An improvement must be demonstrated with matched workloads and statistically meaningful repeated trials. More features must not erase the advantage.

## First experiment

Before writing a new agent architecture: construct an instrumented same-model evaluation of Pi, OpenCode, Loop and a minimal baseline on **at least two models** and a mixture of held-out coding and tool-use tasks. Examine traces. Choose a single costly and avoidable mechanism, prototype it in the smallest possible harness or extension, and rerun the same evaluation.

Whim's first deliverable is a **credible measurement** and a small proven improvement, not a launch announcement or a giant framework.

## Non-goals

- Running model inference for other people or hosting an agent platform.
- Claiming offline behavior while requiring a paid or hosted model.
- Training a foundation model, inventing proprietary algorithms, or chasing artificial runtime-only benchmarks.
- Building every feature before showing a measurable improvement.
- Sacrificing security, reproducibility, or successful outcomes to achieve lower token counts.
- Claiming external benchmark results as Whim results.

**Project name:** Whim (working name). No license has been selected; this research proposal does **not** itself grant an open-source license. Select and add an explicit OSI-approved license before inviting code contributions or publishing a product release.
