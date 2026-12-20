# Whim

**A compact, local-first coding agent runtime, written in Rust.**

> Status: **v0.2.0, active engineering** (December 2026). Whim is usable for everyday coding against a local OpenAI-compatible model server, but it is young: expect rough edges, and read [Limitations](#limitations) before giving it shell access. The Stage 1 ([pilot](evaluation/PILOT.md)) and Stage 2 ([report](evaluation/STAGE2.md)) research findings are preserved verbatim, including negative results. Benchmarking is paused while the runtime is built.

Whim runs on your machine, talks to a model server you choose (llama.cpp, Ollama, LM Studio, vLLM, or a bring-your-own API), and edits code in one workspace directory. There is no Whim server, account, or telemetry.

## Install

Requires a Rust toolchain (1.88+) and the C compiler Rust already expects on your platform (MSVC Build Tools on Windows, Xcode command-line tools on macOS, gcc or clang on Linux); TLS uses `ring`, so CMake is not needed.

```sh
cargo install --path .          # installs the `whim` binary
# or: cargo build --release && ./target/release/whim
```

## Quick start

```sh
# Start a local model server, e.g. llama.cpp:
#   llama-server -m qwen3-4b.gguf --jinja --port 8080

whim                                  # interactive session in the current directory
whim --provider ollama -m qwen3:4b    # use Ollama instead
whim run "fix the failing test in src/parser.rs"   # one task, then exit
whim run --json "..."                 # machine-readable result
whim sessions                         # list saved sessions
whim resume <session-id>              # continue one
whim inspect <session-id>             # tokens, cache hits, guard interventions, unfinished tools
whim tools                            # tool schemas and static prompt size
whim config                           # effective settings
```

In the interactive session, assistant text streams as it is generated and each tool call is shown on one line. The first Ctrl-C interrupts the running turn (killing any running command); a second Ctrl-C exits. `/help` lists the slash commands.

## Configuration

Settings are resolved as: built-in defaults, then the user config file, then `WHIM_*` environment variables, then command-line flags. **Files inside the workspace never change settings**, so a cloned repository cannot redirect your prompts to another server or grant itself shell access.

User config file (JSON): `$WHIM_CONFIG`, else `$XDG_CONFIG_HOME/whim/config.json` or `~/.config/whim/config.json` (`%APPDATA%\whim\config.json` on Windows).

```json
{
  "provider": "ollama",
  "model": "qwen3:4b",
  "exec": "ask",
  "max_turns": 16,
  "context_budget": 12288
}
```

| Provider preset | Base URL | API key from |
|---|---|---|
| `llamacpp` (default) | `http://127.0.0.1:8080/v1` | none |
| `ollama` | `http://127.0.0.1:11434/v1` | none |
| `lmstudio` | `http://127.0.0.1:1234/v1` | none |
| `vllm` | `http://127.0.0.1:8000/v1` | none |
| `openai` | `https://api.openai.com/v1` | `OPENAI_API_KEY` |
| `openrouter` | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` |
| `custom` | `--base-url` | `--api-key-env VAR` or `WHIM_API_KEY` |

API keys are read only from environment variables (`--api-key-env VAR`, `WHIM_API_KEY`, or the preset's own variable). They are never stored in the config file and never accepted on the command line. A preset's variable is only used for that preset's exact origin: `--provider openai --base-url https://other.example/v1` does **not** send `OPENAI_API_KEY`, and it is never sent to a local server. Any key is refused over plain `http://` to a non-loopback host unless you pass `--allow-insecure-http`.

## What is implemented

**Tools** (core set, about 1.4 KB of JSON schema): `read`, `edit`, `write`, `find`, `exec`, and `load_tools`, which names and activates optional tools (currently `read_obs`). Optional tools are discoverable through the actual provider request, and are activated automatically when needed (a spilled observation activates `read_obs`).

**File safety and fidelity**
- Every path is canonicalized (symlinks, junctions) and must stay inside the workspace; this includes each file `find` discovers. Directory symlinks are never followed during search; file symlinks are only read when their target is inside the workspace.
- Files are opened without following a final symlink (`O_NOFOLLOW | O_NONBLOCK` on Unix, `FILE_FLAG_OPEN_REPARSE_POINT` on Windows), must be regular files (FIFOs and devices are skipped, not hung on), and after opening the path must still resolve inside the workspace to the same file (device+inode / volume+file index).
- Writes are atomic: an unpredictable temp file created with `O_EXCL`, fsync'd, then renamed. Permission bits are preserved.
- Edits operate on raw bytes: BOMs, CRLF line endings, invalid UTF-8 and unrelated content are preserved exactly; UTF-16 files (with BOM) round-trip; an LF snippet from the model matches a CRLF file.
- Reads and searches are incremental with per-line, per-file, hit-count and time limits, and honor `.gitignore`, `.ignore` and `.git/info/exclude`.

**Execution**
- Explicit permission policy per capability: `exec` (shell) and `write` (file changes), each `allow`, `ask`, or `deny`. Defaults: `exec=ask`, `write=allow`. With no terminal to ask, `ask` means refuse.
- stdout and stderr are drained while the command runs into bounded head+tail buffers, so memory stays bounded however much a command prints.
- Cleanup is deterministic: when a command finishes, times out or is interrupted, its whole process group (Unix) or Job Object (Windows) is killed, including background jobs it started (`cmd &` does not outlive the call). Unix uses `poll(2)` with no helper threads.
- Environment variables whose names look like credentials are removed from child processes.

**Runtime**
- Reasoning from thinking models (`reasoning_content` or `reasoning`) is collected separately, never displayed and never sent back to the model. If a model finishes with no answer text and only reasoning, Whim can use that reasoning as the answer, labelled as such (`answer_from_reasoning` in `--json` output). Reasoning channels are not guaranteed to be user-facing, so this is on by default only for local (loopback) servers; set it with `--reasoning-answer on|off` or `"reasoning_answer": true|false` in the config file. Reasoning cut off by `max_tokens` is never used.
- Streaming responses with incremental assembly of interleaved tool calls; defensive parsing of malformed responses; invalid tool-argument JSON is returned to the model as an error instead of being executed with empty arguments.
- Deterministic loop guard: blocks an identical call that already failed when nothing has changed since, stops on repeated failures, low-yield search streaks, and error streaks. Commands are compared exactly (whitespace inside quotes matters).
- Large tool outputs are spilled to disk with a bounded preview; observation IDs are validated and only store-created IDs are readable. Context compaction rewrites old tool results to short stubs in infrequent batches and keeps the full text retrievable with `read_obs`.
- Append-only JSONL event log and an atomically written transcript per session under `.whim/sessions/` (directory mode 0700, files 0600, `.whim/.gitignore` keeps them out of git). Known secret values are redacted from the event log, transcript, and tool output sent to the model.
- Resume: tool calls that started but have no recorded result are marked "result unknown" and are never re-executed automatically.
- No redirects are followed and no environment proxy is used for loopback servers, so prompts and keys only go to the configured endpoint. Ctrl-C is honored within ~50 ms even while connecting or during a stalled stream. Streamed responses are bounded in total size, tool-call count, and id/name length.

## Limitations

- **`exec` is not sandboxed.** An approved command runs with your full user privileges, filesystem and network access. Workspace path checks apply only to Whim's own file tools. Use `exec=ask` (the default) and read each command, or `exec=deny`.
- Path checks cannot defeat a concurrent process running as you that swaps directories between check and use; they prevent accidents and model mistakes, not a local attacker.
- Secret redaction only covers values Whim knows about (credential-looking environment variables and the configured API key).
- Search skips files over 4 MiB and UTF-16 files; edits are limited to files up to 8 MiB.
- Token counts in the CLI are estimates (~4 bytes/token) unless the server reports usage.
- CI runs the full test suite on Linux, Windows and macOS, with Windows-specific tests for process cleanup (Job Object), timeouts, cancellation and quoting; the Unix-specific symlink, FIFO and permission-bit tests do not run on Windows, and Whim has not yet been used day to day on Windows or macOS.
- A process that deliberately escapes with `setsid` (Unix) is not killed; Whim stops reading its output after a short grace. On Windows there is a brief window between spawning a command and adding it to the Job Object.
- After Ctrl-C, an abandoned HTTP request thread can linger until the server responds or the read timeout passes; it sends nothing further to the terminal.
- Reasoning text from thinking models is not displayed, so the interactive session shows nothing while a model thinks.
- No MCP, plugins, subagents, or parallel tool execution yet.

## Measurements so far

Only one thing has been measured, on the Linux cloud development container, comparing the release binary with the Python v0.1.0 runtime it replaced: `whim tools` (startup, no model call) took a median of **1.4 ms vs 89 ms** over 20 runs, with peak RSS of about **13 MB vs 22 MB**. This says nothing about agent task completion, token use or end-to-end latency, which have **not** been measured for v0.2.0.

A first end-to-end smoke test on three real coding tasks (a Python bug fix, a multi-file Python feature, a Rust bug fix) is recorded in [evaluation/real-tasks](evaluation/real-tasks/README.md): with Qwen3.5 9B on CPU, Whim completed and verified all three; with Qwen3 4B, one. One run per task, so this is not a success rate.

## Unverified hypotheses

These motivate the design but are not established results:
- Compacting context in infrequent batches (hysteresis) invalidates the server's prefix cache less often than compacting a little every turn.
- A small core tool set with on-demand optional tools improves tool-call accuracy for small local models.
- Blocking identical failed calls before execution saves model turns without hurting completion.

## Development

```sh
cargo test                 # unit, integration and CLI tests; no model or network needed
cargo clippy --all-targets
cargo fmt --check
```

Tests use a scripted provider and in-process HTTP servers; they never run inference. CI (`.github/workflows/ci.yml`) runs fmt, clippy, tests on Linux/Windows/macOS, an MSRV check and `cargo audit`. Regression tests for the PR #2 review findings live in `tests/tools.rs`, `tests/agent.rs`, `tests/provider_http.rs` and the module unit tests.

## Project documents

- [Security and privacy](docs/SECURITY.md): threat model and the current implementation's guarantees.
- [Decision log](docs/DECISIONS.md), [Architecture proposal](docs/ARCHITECTURE.md), [Product specification](docs/PRODUCT_SPEC.md), [Roadmap](docs/ROADMAP.md).
- Research record: [Research synthesis](docs/RESEARCH.md), [Competitive landscape](docs/COMPETITIVE_LANDSCAPE.md), [Evaluation protocol](docs/BENCHMARKS.md), [Sources](docs/REFERENCES.md), [evaluation/](evaluation/README.md).

## Non-goals

- Hosting inference or an agent platform for other people.
- Claiming offline behavior while requiring a hosted model.
- Winning benchmarks by truncation, skipped verification or unsafe permissions.
- Claiming improvements that have not been measured on matched workloads.

**License:** none selected yet. This repository does not grant an open-source license; one must be chosen before accepting outside contributions or publishing a release.
