# Competitive landscape — snapshot, December 19, 2026

This is a **qualitative research snapshot, not an audited feature-parity table**. Repositories are evolving rapidly. Verify current code, licensing, platform support, release and actual feature behavior before implementation or marketing.

| Project | Repository / source | Why it matters to Whim | What not to assume |
|---|---|---|---|
| Pi / pi-mono | https://github.com/badlogic/pi-mono (may redirect; verify canonical destination) | Lean coding agent/toolkit and extensibility; essential token-success baseline | No verified Whim/Pi comparison yet |
| SoL-Pi (NVIDIA) | https://github.com/NVlabs/SoL-Pi | Research-driven context/action optimizations on Pi; reported 44.7–49.0% traffic reduction on 51 tasks | Results generalize beyond EdgeBench |
| OpenCode | https://github.com/anomalyco/opencode | Broad model support, serious developer UX, agent tools and extensibility | Core inefficiency without traces |
| Loop | https://github.com/soketlabs/loop | Rust core, local sessions/tools/providers and resource-efficient runtime claims | Memory wins imply higher task quality |
| Prime Agent | https://github.com/PrimeIntellect-ai/prime-agent | Stateful, programmatic recursive control and persistent working context | Its delegation model is always desirable |
| Hermes Agent | https://github.com/NousResearch/hermes-agent | General-purpose agent features, memory, skills and tool ecosystem | Comparable usage costs without controlling configuration |
| Goose | https://github.com/aaif-goose/goose | Established extensible local-capable agent; historical URL block/goose moved | Anything about old repo location or latest release |
| OpenHands | https://github.com/OpenHands/OpenHands | Broad autonomous software development, execution environments | Hosted components are required for Whim |
| mini-SWE-agent | https://github.com/SWE-agent/mini-swe-agent | Minimal, reproducible baseline and a reminder that agent quality need not mean a giant framework | Minimality equals full feature coverage |
| Codex CLI | https://github.com/openai/codex | High-quality practical benchmark; substantial Rust implementation | Equal model API access and configuration always possible |
| Claude Code | https://docs.anthropic.com/en/docs/claude-code/overview | Industry reference for real-world workflows | Closed-service comparison is apples-to-apples without same model |
| Harbor / Terminal-Bench | https://github.com/harbor-framework/harbor ; https://github.com/harbor-framework/terminal-bench | Evaluation runner and task definitions, not a competitor agent | Version-neutral or unlimited free evaluation |

### First four reference implementations to inspect in code

**Pi:** tool loop, prompt construction, context turnover, extensions and resuming. Ask where tokens are spent, not just how few core files exist.

**OpenCode:** mature feature breadth: providers, sessions, tools, integration hooks, frontend and permissions. Inspect how modular it actually is under real workloads.

**Loop:** startup/memory, provider abstraction, session handling, sandbox boundaries and observed execution traces. Confirm any benchmark methodology independently.

**Prime Agent and SoL-Pi:** two different design choices: programmatic persistent control vs optimized context/action management. These are research material, not automatically compatible modules to combine.

### Competitive positioning we could reasonably test

**Proposed position:** an agent runtime that runs on the user's machine, works equally with hosted and local models, and where full developer-grade capabilities are available, but context and resource expenditure scales with *what the task needs*, not everything the installation supports.

Differentiation is **not** “Rust,” “small binary,” “AI native,” “has MCP,” “has subagents,” or “supports many models.” All are copyable features and/or already exist.

A meaningful demonstration would show Whim on the same model and verified task suite:
1. matches or improves completion and safety;
2. reduces charged tokens per *verified success* and/or wall-clock time;
3. delivers important end-user features without eager context or memory penalties;
4. remains robust with large plugin catalogs, long sessions and low-power hardware, across both hosted and local models (including offline use with a local model).

### Competition risks

- Incumbents can adopt context compression and efficient tool selection.
- Different models can invert harness rankings.
- Users may prefer familiar UX and ecosystem even with modest efficiency gains.
- Model provider caching and token billing can change outcomes.
- Benchmark harnesses can accidentally favor one tool protocol.
- Existing licenses may limit what code can be reused: inspect each repository's actual current license, subdirectories, dependencies and trademark terms before reuse.

### Required due diligence before claims

For every chosen competitor, record exact repository SHA, tag, license, platform, model/provider settings, enabled tools, prompt bytes, token usage method, runtime memory measurement, benchmark adapter, sandbox, max turns/time, retry behavior and verification procedure. Do not hardcode GitHub-star counts as durable evidence; they change daily.
