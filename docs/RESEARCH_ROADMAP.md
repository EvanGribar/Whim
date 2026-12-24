# Research-first delivery roadmap

> Superseded by [ROADMAP.md](ROADMAP.md). Kept as part of the research record.

## The strategic constraint

Whim is intended as a genuinely capable **feature-rich** harness; however, features added before evidence risk reproducing existing products with more bugs. The roadmap separates research, minimal usable application and capability breadth. There is no promise of a 100x result.

## Phase 0: reproduce and understand (no new agent core)

Deliverables:
- Pin source/tag and platform for Pi, OpenCode, Loop and optionally Prime Agent.
- Choose accessible local model, optional BYO provider and bounded research budget.
- Build reusable task fixtures and independent verifiers; capture complete usage + time + permissions.
- Profile trace distribution: model round-trips, tool cost, context size, repeated reads and failed commands.
- Run small pilot, then held-out comparison. Publish what could not be measured.

**Exit gate:** a reproducible baseline and *specific high-cost mechanism* worth testing. If no meaningful gap exists, work on an upstream extension or contribute to an existing harness instead of starting from scratch.

## Phase 1: proof-of-advantage spike

Pick **one** mechanism, likely bounded observations + exact source rehydration or lazy tool discovery. Implement as a small extension/prototype to existing harness if possible. Instrument correctness, context recall, cost and wall time. Roll back if results deteriorate.

**Exit gate:** controlled evidence on two model pairings, security non-regression and a clear description of why the improvement exists. No branding, landing page or parallel subsystem rewrites.

## Phase 2: minimal usable Whim

A single CLI that runs locally, with session persistence, a provider adapter that treats hosted APIs and local servers equally, file/shell tools, security approval and trace export. Build only what must be owned to preserve the proven advantage.

**Exit gate:** completion of real coding tasks, test/diff evidence, crash recovery and safety gates on Windows and at least one other OS. Full run reproducible by another maintainer.

## Phase 3: capability richness without always-on overhead

Priority order conditional on user value:
1. tool/skill/MCP discovery, isolation and selective schemas;
2. reliable context/session continuity, model fallback, prompt cache control;
3. Git and worktrees, LSP integrations, edit/apply verification;
4. extensible skills/plugins/hooks and headless API;
5. bounded parallelism, optional subagents, cancellation and checkpoints;
6. observability and repeatable A/B performance experiments;
7. TUI and optional desktop UX;
8. additional general-purpose local tasks (files, docs, browser) behind explicit permissions.

Every module comes with functional tests, enabled/disabled performance measurements, docs and removal path. Maintain a public capability matrix rather than promising unsupported parity.

## Phase 4: reproducibility, adoption, quality

- Signed/versioned local installs with reliable upgrades/uninstalls.
- Public benchmark artifacts with paired task outcomes and limitations.
- Real users on Windows, macOS, Linux; failure telemetry only if explicitly opted in.
- Clear code contribution pathway and governance.
- Security review and dependency audit.
- More held-out models and tasks; independent external replication.

## Stop/pivot criteria

Stop a new core rewrite if:
- baseline reproduction proves the supposed gap is already solved;
- proposed mechanism loses meaningful correctness or requires hiding tool features;
- the gain only exists on one cherry-picked task/model;
- security / local-only guarantees cannot be preserved;
- maintenance complexity exceeds solo-developer capacity.

A successful outcome may be a powerful Pi/OpenCode extension, and that can be strategically better than a redundant full harness. Keep that decision open through Phase 1.

## Immediate checklist

- [ ] Obtain and pin reference tool source versions.
- [ ] Define local hardware and inference constraints.
- [ ] Write 10–20 verified evaluation fixtures.
- [ ] Build instrumentation schema before any agent feature.
- [ ] Reproduce a baseline and inspect 10 failure/inefficiency traces.
- [ ] Record first mechanism as an ADR with contrary evidence.
- [ ] Run controlled pilot, report uncertainty and decide go/no-go.

Estimated timing is intentionally omitted: experimental results, model access, and security complexity determine progression.
