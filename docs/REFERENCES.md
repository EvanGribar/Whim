# Sources and verification register

Snapshot assembled December 19, 2026. Links to public papers, project repositories and standards are provided for independent verification. Claims in research documents are attributed to authors; **not Whim results**. GitHub repositories and current capabilities can change quickly.

## Research / benchmark papers

1. **HarnessTax: How Much Does the Harness Matter for Coding Agents?** Published December 3, 2026. https://arxiv.org/abs/2612.05657 . Eight models; compares Claude Code, Codex and Pi across tasks. Notes Pi on cost-success Pareto frontier. Check exact protocols before numerical comparison.
2. **Pairing Matters: Performance, Failures, and Efficiency in Lightweight Coding Agents.** October 23, 2026. https://arxiv.org/abs/2610.32131 . Six harnesses, three small coding models, 100 SWE-bench Verified tasks, 1,800 runs. Variation in charged tokens/resolved task. Harness-model pairing is material.
3. **SoL-Pi: Recursively Scaling Auto-Research Loops for Efficient Agent Harness.** September 2026. https://arxiv.org/abs/2609.20519 ; https://research.nvidia.com/labs/eai/publication/sol-pi/ ; https://github.com/NVlabs/SoL-Pi . Authors report comparable performance with 44.7–49.0% less traffic on a 51-task EdgeBench suite. Do not conflate their findings with all workloads.
4. **Terminal-Bench: Benchmarking Agents on Hard, Realistic Tasks in Command Line Interfaces.** January 2026. https://arxiv.org/abs/2601.11868 . Describes Terminal-Bench 2.0 and 89 manually verified tasks.
5. **SWE-Bench Pro V2: A Cleaner, Harder-to-Game Coding Benchmark.** October 2026. https://arxiv.org/abs/2610.24206 . Describes dataset quality issues and repairs, supporting rigorous task validation.
6. **What's in Your Agent's Context? Context Privilege Escalation Attacks against AI Agent Harness.** September 2026. https://arxiv.org/abs/2609.01222 . Context assembly security threats across harnesses.
7. **Doc2Harness: Benchmarking LLMs on Long-Horizon Harness Engineering of Coding Agents.** October 2026. https://arxiv.org/abs/2610.20344 . Evaluation of harness-engineering tasks, useful for later harness optimization experiments.

## Primary public projects

- Pi: https://github.com/badlogic/pi-mono (URL redirects in some GitHub interfaces; resolve canonical repository before pinning).
- OpenCode: https://github.com/anomalyco/opencode
- Loop: https://github.com/soketlabs/loop
- SoL-Pi: https://github.com/NVlabs/SoL-Pi
- Prime Agent: https://github.com/PrimeIntellect-ai/prime-agent
- Hermes Agent: https://github.com/NousResearch/hermes-agent
- Goose: https://github.com/aaif-goose/goose (new canonical organization, formerly block/goose).
- OpenHands: https://github.com/OpenHands/OpenHands
- mini-SWE-agent: https://github.com/SWE-agent/mini-swe-agent
- Codex: https://github.com/openai/codex
- Harbor: https://github.com/harbor-framework/harbor
- Terminal-Bench: https://github.com/harbor-framework/terminal-bench
- Alternative harness benchmark: https://github.com/NaC-L/harness-bench

## Standards and security guidance

- MCP client practices, including tool catalog/context considerations: https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/docs/2026-07-28/develop/clients/client-best-practices.mdx
- MCP secure design: https://github.com/cosai-oasis/ws4-secure-design-agentic-systems/blob/main/whitepapers/model-context-protocol-security.md
- Trail of Bits MCP context protection: https://blog.trailofbits.com/2025/07/28/we-built-the-security-layer-mcp-always-needed/

## How to use the evidence honestly

- **Primary repository** verifies the project exists and documents its ambitions; it does not validate marketing claims.
- **Research paper** documents a methodology and author-reported results; it does not prove another project's performance.
- **Benchmark leaderboard** is a snapshot of a particular model, adapter, scoring protocol, version, budget and date.
- **Local reproduction** should record fixed inputs and all failures, plus full methodological limitations.
- Do not quote incompatible “speedups” as one number. Distinguish execution time, tokens, billed cost, process memory, inference memory, throughput and correctness.
