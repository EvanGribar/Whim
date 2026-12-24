# Architecture

## As built

One Rust crate holds the runtime. The terminal client and the Windows app both build their agent with `whim::host::assemble`, so they share permission rules and settings.

```text
  terminal client (cli, input)        desktop app (desktop/, Tauri + React)
                      \                 /
                       host (assemble, events, approvals, cancel, undo)
                                   |
                   agent (turn loop, loop guard, verify, context)
             /                     |                          \
  provider (chat completions,   tools + permissions       events, sessions,
  responses, chatgpt)           workspace, process, jobs, checkpoint
                                mcp, navigation
```

| Area | Modules in `src/` |
|---|---|
| Turn loop and stopping | `agent`, `loop_guard`, `repetition`, `verify`, `answer_format` |
| Model providers | `provider`, `responses`, `compat`, `chatgpt`, `message` |
| Context | `context`, `instructions`, `catalog` |
| Tools and safety | `tools`, `workspace`, `walk`, `fileio`, `process`, `jobs`, `permissions`, `command_rules`, `redact`, `secret`, `syntax`, `diff` |
| Extensions | `mcp/`, `navigation`, `workflows`, `image` |
| Sessions | `events`, `checkpoint` |
| Front ends and settings | `host`, `cli`, `input`, `config` |

Sessions are an append-only JSONL event log plus an atomically written transcript under `.whim/sessions/`. There is no OS sandbox and no plugin API.

## The original proposal

Everything below was written before any code, as research. Parts of it were built differently or not at all.

## Design principle: rich capabilities, demand-loaded costs

A compact **policy-enforcing local core** orchestrates model turns and tool actions. Everything else is an optional capability loaded only when needed. The same core must support hosted and local inference equally, headless use and rich interfaces.

```text
                    CLI / TUI / headless SDK / optional desktop
                                  |
                       event log + session state
                                  |
       +--------------------- Agent coordinator --------------------+
       | context budgets | model adapter | policy | scheduling    |
       +---------------+------------------+------------------------+
                       |                  |
             provider adapter       capability registry
             hosted or local        tools / MCP / skills / plugins
                       |                  |
             response stream     permission broker + OS sandbox
                                          |
                                   local workspace
```

**Trust boundaries:** prompt assembly != authorization. A model request is always untrusted for performing side effects. Tool responses, repo instructions, package docs, MCP descriptions and web pages are untrusted text, not policy.

## Major modules

### 1. Event and session state

Append-only events: turn created, model request, model response, tool intent, permission result, tool start/completion, artifact/diff, checkpoint, failure, cancellation. Event IDs and idempotency markers allow deterministic replay of *state*, not blind re-execution of physical side effects. Durable local store: start with SQLite or a journaled append-only log; benchmark before choosing.

Crash recovery: a command that started but has no confirmed completion is **unknown**, not “safe to retry.” Display and reconcile.

### 2. Provider protocol

Normalize: streaming deltas, tool calls, typed refusal/errors, usage/cached usage, context-size declarations, thinking settings, cancellation, and optional modalities. Do **not** erase important provider-specific fields. Support capability negotiation and fallbacks with explicit warnings.

**Hosted and local providers are equally first-class.** Hosted APIs (OpenAI, OpenRouter and compatible services) and local runtimes (llama.cpp, Ollama, LM Studio, vLLM) go through the same adapter. For each, verify versions, streaming and tool-call schema adherence; for local runtimes, also verify actual offline installation pathways.

### 3. Context/observation engine

Partition context into: fixed instruction prefix, task intent, verified state, selected retrieved documents, selected tool declarations, recent turns and compacted history. Maintain explicit per-segment token budgets and provenance.

Large tool outputs should be stored locally as references (with bounded previews), allowing targeted re-read. Compaction is reversible *by retrieval*, never claims lossless summarization. Exact errors and file diffs should remain available. Compare against simpler baselines; early complexity is not automatically justified.

**Tool discovery:** local indexed registry and filtered schemas; measure false negative tool selection. Token savings that make tools undiscoverable are invalid. Cache stable prefixes only where supported and safe; explicitly account for writes/reads.

### 4. Tool executor / permission broker

Typed inputs/outputs, stdout/stderr bounds, exit codes, timeout, cancellation, parent process tracking, environment allowlist, working directory, resource limits and audit logging. Read-only ops may parallelize; mutating operations require dependency analysis or serialize by default. The broker, not the model, approves permissions.

Path canonicalization should resist symlink traversal and race conditions; shell safety depends on OS isolation, not regex-only input filtering. Explicitly distinguish “read-only” from commands that claim read-only but execute code.

### 5. Feature module boundary

Feature modules register capabilities and metadata on disk, do **not** eagerly inject instructions, load models or spawn processes. Plugins get a least-privilege API; experimental code-mode evaluation uses a sandbox with exposed capabilities rather than unlimited access to host language/runtime.

MCP tools are useful but must not be considered trusted merely because they were installed. Treat schemas, descriptions and returned data as potentially attacker-controlled.

### 6. Verification and recovery

Prefer deterministic checks (tests, compiler/LSP diagnostics, diff validation) before costly AI review. Verification is task-specific and must be identified in logs. A test passing is evidence, not universal correctness.

Retry only transient failures using budgeted exponential backoff. Stop on repeated identical errors, user-defined limits, and permission denials. Cancellation must propagate through spawned processes.

### 7. Multi-agent design

Out of initial build until evidence. If enabled: explicit task scopes, budgets, immutable/isolated worktrees when writing code, structured merge/review, limited depth and fan-out. Compare cost/success against a single-agent baseline. Spawn no subagent by default simply because one is available.

## Language decision

Decided on 2026-12-19: Rust ([D-008](DECISIONS.md)). The comparison below is the record from before that.

**TypeScript/Node:** fastest initial implementation, strong SDK/ecosystem and accessible debugging; may cost more startup/runtime memory.

**Rust:** strong for low-level resource control and single-binary distribution; increased complexity and slower iteration for a solo developer.

**Hybrid:** a native process coordinator with JS/TS extensions; extra boundary complexity and packaging risk.

**Recommendation:** prototype algorithms in the language that speeds learning and controlled measurement (likely TypeScript), then move *measured* hot paths to native code if the profiling evidence justifies it. Native-first is not the differentiator.

## ADRs needing benchmarks

- Event format/state store; integrity and crash recovery.
- Model adapter boundaries and provider-specific optimizations.
- Tool schema exposure: eager vs retrieval vs hierarchical.
- Full observations vs bounded summaries and local references.
- Process isolation on Windows/macOS/Linux; least-privilege API.
- Optional plugin packaging/SDK compatibility and ABI.
- File editing strategy and conflict-safe Git operations.
- Platform-native UI vs TUI later.

## Failure modes

Context summaries lose important details; tool metadata is prompt-injected; plugin results leak secrets; provider token estimates lie; stale caches change outcomes; concurrent edits race; crash replay repeats writes; sandbox differences invalidate performance comparison; framework scope exceeds solo capacity.

Build against explicit tests for each failure class. No architectural decision is final merely because this file sketches it.
