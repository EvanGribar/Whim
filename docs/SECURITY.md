# Threat model and secure-by-default requirements

Whim is a **local application with potentially powerful filesystem, shell, network and plugin access**. Running locally does not imply safe by default. A compromised repository, file, MCP server or model output can cause damage, even without Whim hosting any cloud service.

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

## Current implementation (v0.2.0)

What the code actually guarantees today, and what it does not:

| Area | Implemented | Not provided |
|---|---|---|
| File tool paths | Canonicalized (symlinks, junctions) and contained in the workspace; every file found by `find` is re-validated; final component opened without following links (`O_NOFOLLOW`/`O_NONBLOCK`, `FILE_FLAG_OPEN_REPARSE_POINT`) with a post-open identity re-check (dev+inode / volume+file index); non-regular files refused | Protection against a concurrent same-user process racing directory swaps |
| Writes | Atomic replace via unpredictable `O_EXCL` temp file, fsync, mode preserved, parent re-checked before rename | Preservation of ownership, ACLs, xattrs or hard links |
| Shell (`exec`) | Explicit `allow`/`ask`/`deny` policy (default `ask`, refused without a terminal); bounded output; on exit, timeout or Ctrl-C the whole process group (Unix) or Job Object (Windows) is killed, including background jobs; credential-looking env vars removed | **Any OS-level isolation.** An approved command has the user's full privileges, filesystem and network access |
| Syntax check | After `edit`/`write`, installed language parsers (`python3`, `node`, `rustfmt`, `gofmt`, `ruby`, `php`, `bash`) read a copy of the file in parse-only mode, also with `exec=deny`; they are found only in absolute `PATH` entries outside the workspace, start in `/` (`%SystemRoot%` on Windows), so settings files in the workspace or a shared folder can't redirect them, without credential-looking env vars, and stop after 3 s; `--syntax-check off` disables it | Protection against a bug in one of those parsers |
| Secrets | Known secret values redacted from tool output sent to the model, event logs and transcripts; session files 0600 in a 0700 `.whim/` with a `*` gitignore; API keys only from env vars, never on the command line or in config files; ChatGPT sign-in tokens in an owner-only `chatgpt-auth.json` next to the config file (Unix; Windows relies on the profile folder), refused by file tools and redacted | Detection of secrets Whim was not told about (e.g. a password inside an arbitrary file) |
| Provider | No redirects followed; no environment proxy for loopback servers; preset keys bound to the preset's exact origin; keys refused over remote plain HTTP unless explicitly allowed; credentials redacted from `Debug`; bounded streaming allocations; workspace files cannot change settings | TLS pinning; protection against a malicious model server you configured yourself |
| Instruction files | `AGENTS.md`/`CLAUDE.md` are untrusted repository content that becomes model instructions only; they never change settings or permissions, exec stays `ask` by default, a repository instruction file that resolves outside the repository is refused, total size capped at 32 KiB, `--no-instructions` turns them off | Prompt injection through instruction files: a malicious repository can still steer the model, as it can through any file the model reads |
| Recovery | Tool calls without a recorded result are reported as unknown on resume and never re-run automatically | Automatic rollback of partially applied side effects |
| Desktop app (Windows) | Same runtime, permission rules and workspace checks as the terminal client; keys typed in the app are stored in Windows Credential Manager, one per server origin, and not sent over plain HTTP to another machine unless the config file allows it; a content security policy limits the web view to the app's own files | Code signing (Windows asks before running it). Choosing "Allow all" in the app lets commands and file changes run without asking |
| Prompt injection | Tool output is data in tool messages; side effects still go through the permission policy | Any semantic defense against instructions embedded in files or command output |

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

## Command rules and what is shown for approval

- `allow_commands` / `--allow-cmd` skip the approval question for commands whose every part starts with an allowed prefix. The parser is strict and falls back to asking (see `src/command_rules.rs`). An allowed program still runs with your full privileges and any arguments the model chooses.
- `deny_commands` / `--deny-cmd` refuse matching commands in every mode. This is protection against mistakes, not against a determined command.
- Rules come only from the user config file, flags and the chat, never from the workspace.
- `--until COMMAND` and `/until COMMAND` run without approval in every `exec` mode, because the user wrote the command. A deny rule still refuses it. The model cannot set or change the command, but it can change files the command runs.
- Images are attached only by the user (`--image`, `/image`). The content must be a PNG, JPEG, GIF or WebP file. Images are not redacted.
- Control characters and text-direction overrides in commands, paths, diffs and tool results are printed as escapes, so model output or a file can't redraw the terminal to disguise a request. The model's own answer text is not filtered.
