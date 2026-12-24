# Whim product requirements

> Written as a proposal before any code, and kept as the description of where Whim is heading. For what works today see the [README](../README.md); for what comes next see the [roadmap](ROADMAP.md).

## Product promise

A local app that orchestrates AI agents with rich real-world capabilities and **high verified output quality per unit of time, money and compute**. The app runs locally, works equally well with hosted model APIs and local inference servers, favors neither, and never requires Whim-operated infrastructure.

**Who:** individual power users and developers, initially AI-assisted software developers who already understand tools, branches, diffs and terminal commands. Later: general-purpose local automation with strict permission controls.

## Non-negotiable behavior

- Fully local control-plane, files, session store, search/index, configuration, telemetry and tool execution. No mandatory account, cloud service or calls to a Whim endpoint. Explicit network usage only when user picks a remote model/tool.
- Provider neutrality: hosted APIs (OpenAI, OpenRouter and other OpenAI-compatible services) and local servers (llama.cpp, Ollama, LM Studio, vLLM) are equal options. No preset, prompt or default should quietly assume one kind of model.
- Offline mode, for users who choose a local model: compatible user-installed local LLM, locally available dependencies and tools, no hidden download requirement after installation.
- Bring your own models; support modern streaming, tool calling, context limits, retries, cancellation and honest capability negotiation. Do not silently emulate unsupported model features.
- Persist sessions and resume after process interruption without silently repeating destructive operations.
- Default-deny or ask for consequential shell/file/network writes; provide clear audit trails and granular scopes.
- Report failure, partial completion and unknowns honestly. Never fabricate a tool result or call success.
- Feature modules may be installed without being injected into every model prompt.

## Capability inventory / release classification

| Area | Minimum usable product (MVP) | Expansion | Research / optional |
|---|---|---|---|
| Execution | Sequential tool-use loop, cancellation, timeouts, typed error handling | Parallel *independent* tools, retry policy, deterministic workflow steps | Adaptive policies |
| Providers | At least one local runtime + one BYO remote API | Multiple protocol-compatible providers, reasoning controls, fallback | Experimental provider optimization |
| Files/code | Read/search/edit with diff preview, tests, Git status | LSP diagnostics, worktrees, AST-assisted selection | Cross-repository workflows |
| Context | Explicit budgeting, bounded observations, compaction with recoverability | Tool/schema discovery, cached segments, selective rehydration | Learned context selection |
| Sessions | Durable history, resume, streaming progress | Checkpoints, rollback on supported tools, export/import | Branchable multi-session state |
| Tools | Shell, filesystem, typed registry | MCP client, skills, plugin API, bounded programmatic orchestration | Browser/desktop tools |
| Security | Permission scopes, local-only defaults, secret redaction, path checks | OS sandbox integrations, hardened MCP boundaries | Policy verification and red-team suite |
| Agents | Single competent agent | Bounded subagents, task delegation, shared artifacts | Self-improving agent policies |
| UX | CLI + headless JSON output | TUI, SDK, desktop app | Distributed operation (out of local-only scope if mandatory) |
| Diagnostics | Provider usage, latency, tool time, task traces | Trace replay, benchmark exports, regressions | Profile-guided optimization |

This is a **destination map**, not an instruction to implement all capabilities before proving one advantage.

## Primary use cases

1. “Fix this failing test”: inspect local code, edit safely, run tests, report verified result and diff.
2. “Understand this large codebase”: discover relevant files without flooding context.
3. “Use the model that fits”: switch between a hosted frontier model and a local model without changing tools, permissions or workflow; with a local model, work offline with no external request.
4. “Continue after crash”: recover state without rerunning previously completed shell actions blindly.
5. “Use many integrations”: register many tools while exposing only relevant schemas and verifying discovery recall.
6. “Run long task”: durable trace, bounded spending, approval gates and proper partial progress.
7. “Review generated code”: diff, syntax, tests, unresolved warnings and provenance.

## Human-facing quality gates

- Fresh install to first working task on Windows, macOS and Linux, with either a hosted API key or a local server, follows documented reproducible steps.
- Errors explain what happened and what to do next.
- Accessible, readable terminal interaction; no compulsory dashboard/browser.
- Clearly visible model/provider, cost estimate, active tool, permissions and task state.
- Simple model config, session export/delete, secret storage; no surprise network traffic.
- Plugin failures are isolated, not whole-process failures.
- Docs written for developers without deep ML or compiler expertise.

## What makes a product feel “Bob-level”

Users should perceive faster iteration **and** better output, not merely impressive microbenchmarks. A valuable Whim demonstration compares the same task/model and shows: verified working code, trace, elapsed time, tokens charged, retries, tool calls, context volume and side effects. If performance only improves by dropping capabilities or permissions, it does not meet the product promise.

## What isn't a product claim yet

“World's best,” “100x,” “frontier intelligence,” and specific sub-100ms startups or memory footprints are **aspirational hypotheses**. Do not publish them as achieved or use synthetic performance numbers in README badges.
