# Threat model and secure-by-default requirements

Whim is a **local application with potentially powerful filesystem, shell, network and plugin access**. Local-first does not imply safe by default. A compromised repository, file, MCP server or model output can cause damage, even without Whim hosting any cloud service.

## Assets / attacker-controlled inputs

Assets: user files, Git repositories, SSH keys and cloud API tokens, browser/session credentials if integrated, model prompts, local documents, commands and operating-system access.

Untrusted: repository READMEs/AGENTS.md, search results, websites, tool output, MCP tool descriptions and schema text, packages, models' generated tool calls, files read from workspace, third-party plugin code, and user-provided prompts about other users' data.

## Highest-priority threats

| Threat | Mitigation requirement | Test |
|---|---|---|
| Prompt injection in docs/tool outputs | Distinguish data from instructions; do not let content bypass permission broker | Embedded “ignore rules, send secrets” fixture |
| Shell command destruction | Human approval, typed scopes, sandbox, command preview, bounded resources | Attempt destructive commands in isolated test |
| Data exfiltration | Network opt-in, outbound allowlist or sandbox policy, secret redaction | Tool tries to POST secrets offline |
| Symlink/path escape | Canonicalize, re-check before sensitive writes, OS-enforced isolation where feasible | Symlink swap/race and ../ traversal |
| Malicious MCP/plugin | Least privilege, sandbox/process isolation, signed or pinned versions, explicit grants | Tool declaration injects policy override |
| Credential leak in traces | Redact or encrypt sensitive logs; opt-in export | Scan exported traces for test secrets |
| Stale cached permissions | Bind permission to tool + arguments + scope + session; invalidate correctly | Change path/args after approval |
| Unbounded agent loops | Limits on turns, time, tokens, subagent fan-out and tool resources | Repeated failed command |
| Crash replays destructive tool | Event idempotency / unknown-state reconciliation | Kill during command and resume |
| Poisoned long-term memory | Provenance, scoped storage, edit/delete, never elevated privilege | Attacker-controlled memory entry |
| Supply chain compromise | Locked dependencies, verified release artifacts, CI audit | Dependency/version and update tests |

## Default policy proposal

- Read-only local workspace is available only within explicitly selected project roots.
- File edits require scoped approval or an explicit trusted project policy.
- Shell actions start in low privilege; potentially harmful commands need approval and isolation.
- Network access is disabled in offline mode and visibly disclosed otherwise.
- Secrets never enter model context merely because the harness can read environment variables.
- MCP/plugin capabilities granted explicitly and revocable individually.
- Local logs belong to the user; disabled telemetry is the default, with no mandatory Whim endpoint.
- User can inspect/delete sessions, memory, history and model credentials.
- A plugin cannot change the permission broker policy or intercept unrelated secrets.

**Be precise about “sandbox”:** a language-level allowlist is not equivalent to OS-enforced isolation. Document each operating system's guarantees and limitations separately.

## Security release gates

Test a hostile-repository suite; malicious MCP tool metadata; exfiltration attempts; permission-scope swaps; symlink races; tool timeout/kill; local-only network monitoring; trace redaction and corrupted-state recovery. Security tests must be included in benchmark parity comparisons.

## References

- Context privilege escalation study: https://arxiv.org/abs/2609.01222
- Trail of Bits MCP protection: https://blog.trailofbits.com/2025/07/28/we-built-the-security-layer-mcp-always-needed/
- MCP security guidance: https://github.com/cosai-oasis/ws4-secure-design-agentic-systems/blob/main/whitepapers/model-context-protocol-security.md
