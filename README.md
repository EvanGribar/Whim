# Whim

**A compact coding agent, written in Rust, that runs on your machine and works with the model provider you choose, hosted or local. It has a terminal client and an early Windows desktop app.**

> Status: **v0.2.0, active engineering** (December 2026). Whim works with any OpenAI-compatible chat-completions endpoint, or with a ChatGPT plan, but it is young: expect rough edges, and read [Limitations](#limitations) before giving it shell access. The Stage 1 ([pilot](evaluation/PILOT.md)), Stage 2 ([report](evaluation/STAGE2.md)), and Stage 3 ([Whim vs. OpenCode](evaluation/s3/README.md)) evaluation reports are preserved verbatim, including negative results.

Whim runs on your machine and edits code in one workspace directory. The model can be anywhere: a hosted API such as OpenAI or OpenRouter, a local server such as llama.cpp, Ollama, LM Studio or vLLM, or any other OpenAI-compatible endpoint. Whim treats hosted and local providers as equals and does not steer you toward either; pick whichever model does the job. There is no Whim server, account, or telemetry: your prompts go only to the provider you configure.

## Install

### Windows desktop app

**[Download Whim for Windows](https://github.com/EvanGribar/Whim/releases/latest/download/Whim-setup.exe)**

1. Open the downloaded `Whim-setup.exe`.
2. The installer is not code-signed, so Windows may show "Windows protected your PC". Click **More info**, then **Run anyway**.
3. Follow the installer, then open Whim from the Start menu.

It needs no administrator rights and no developer tools, and it updates itself. It is an early app: see [desktop/README.md](desktop/README.md) for what is missing.

![The desktop app showing a task, with demo data](desktop/screens/task.png)

### Terminal client

Download the archive for Windows, macOS (Apple silicon) or Linux (x86-64) from the [latest release](https://github.com/EvanGribar/Whim/releases/latest), or build it from source with a Rust toolchain (1.88+) and your platform's C compiler (MSVC Build Tools on Windows, Xcode command-line tools on macOS, gcc or clang on Linux). TLS uses `ring`, so CMake is not needed.

```sh
cargo install --path .          # installs the `whim` binary
# or: cargo build --release && ./target/release/whim
```

## Quick start

Start a local model server or set a hosted API key, then run `whim`. With no provider configured, Whim uses a local server that answers on its default port (llama.cpp, then Ollama, LM Studio, vLLM), else `OPENAI_API_KEY`, else `OPENROUTER_API_KEY`, else your ChatGPT sign-in, and prints what it picked. On a local server it also picks the loaded model, or the first one listed. A hosted provider needs `-m`, because which model you pay for is your choice; leaving it out lists what the provider offers.

To choose yourself:

```sh
# Hosted API (key read from the environment):
export OPENROUTER_API_KEY=...
whim --provider openrouter -m <model-id>

export OPENAI_API_KEY=...
whim --provider openai -m <model-id>

# Your ChatGPT Plus or Pro plan (no API key, see below):
whim login
whim --provider chatgpt -m <model-id>

# Local server, e.g. llama.cpp or Ollama:
#   llama-server -m qwen3-4b.gguf --jinja --port 8080
whim --provider llamacpp
whim --provider ollama -m qwen3:4b     # -m is optional on a local server
```

Once a provider is set (on the command line or in the config file below), the rest works the same whichever you chose:

```sh
whim                                  # interactive session in the current directory
whim run "fix the failing test in src/parser.rs"   # one task, then exit
whim run --json "..."                 # machine-readable result
whim plan "where should retries go?"  # one read-only task
whim run --until "cargo test" "fix the parser"  # keep going until the command passes
whim run --image shot.png "match this layout"   # send an image
whim run --effort high "find the race"          # reasoning effort
whim map retry                       # local source outline, no model
whim tests src/provider.rs           # suggest related tests
whim run --map --skill review "review retries"  # add only requested context
whim fork                            # copy the latest conversation
whim profile                         # inspect repeated reads and tool costs
whim delegate retry "draft the fix"  # separate agent and Git worktree
whim sessions                         # list saved sessions, most recent last
whim continue                         # pick up the most recent session (or: whim continue "next task")
whim resume <session-id>              # continue a specific one (no id: the most recent)
whim undo                             # revert the file changes of the last task (most recent session)
whim inspect <session-id>             # tokens, cache hits, guard interventions, unfinished tools
whim tools                            # tool schemas and static prompt size
whim mcp                              # start configured MCP servers, list their tools
whim config                           # effective settings
```

In the interactive session, assistant text streams as it is generated and each tool call is shown on one line. The first Ctrl-C interrupts the running turn (killing any running command); a second Ctrl-C exits. `/help` lists the slash commands.

On a terminal the prompt is a line editor. Up and Down recall earlier messages (kept per workspace in `.whim/history`, with known secret values removed), Ctrl-R searches them, and Tab completes `/commands` and `@paths`. Text pasted over several lines stays one message; Alt-Enter or a trailing `\` starts a new line. Every file change is shown as a diff, and with `--write ask` the diff comes before the question.

See [On-demand workflows](docs/WORKFLOWS.md) for goal loops, images, reasoning effort, language server navigation, model routing, user skills, selective undo, worktrees and the costs of each option. Normal tasks have no mandatory planning step.

## Configuration

Settings are resolved as: built-in defaults, then the user config file, then `WHIM_*` environment variables, then command-line flags. **Files inside the workspace never change settings**, so a cloned repository cannot redirect your prompts to another server or grant itself shell access.

User config file (JSON): `$WHIM_CONFIG`, else `$XDG_CONFIG_HOME/whim/config.json` or `~/.config/whim/config.json` (`%APPDATA%\whim\config.json` on Windows).

```json
{
  "provider": "openrouter",
  "model": "<model-id>",
  "exec": "ask",
  "max_turns": 16
}
```

| Provider preset | Where it runs | Base URL | API key from |
|---|---|---|---|
| `openai` | hosted | `https://api.openai.com/v1` | `OPENAI_API_KEY` |
| `chatgpt` | hosted | `https://api.openai.com/v1` | none (`whim login`) |
| `openrouter` | hosted | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` |
| `llamacpp` | local | `http://127.0.0.1:8080/v1` | none |
| `ollama` | local | `http://127.0.0.1:11434/v1` | none |
| `lmstudio` | local | `http://127.0.0.1:1234/v1` | none |
| `vllm` | local (or your own server) | `http://127.0.0.1:8000/v1` | none |
| `custom` | anywhere | `--base-url` | `--api-key-env VAR` or `WHIM_API_KEY` |

`custom` covers any other OpenAI-compatible endpoint, hosted or self-hosted. Every preset goes through the same agent loop, tools, permission policy and context handling. Provider-specific behavior is limited to a few request fields: llama.cpp's `cache_prompt` hint for loopback servers, `cache_control` for Claude models on OpenRouter (both turned off by `--no-cache`), and the field that carries `--effort`. See [Model options](docs/WORKFLOWS.md#model-options-and-failures).

### Token limits

You normally don't set these. When a session starts, Whim asks the server for its context window (llama.cpp, Ollama, LM Studio, vLLM, OpenRouter, and services that list it under `/models`). The reply limit is a quarter of the window, between 1,024 and 8,192 tokens, and history is compacted to fit what is left. A reply that gets cut off is retried with up to twice that limit, or more on a large window, never over 32,768.

| Window not reported | `context_budget` | `max_tokens` |
|---|---|---|
| Server on this machine | 12,288 | 3,072 |
| Hosted, including OpenAI and ChatGPT plans | 128,000 | 8,192 |

`--context-budget`, `--max-tokens` and their config keys override this, and a `max_tokens` you set is never raised. If a model refuses a reply limit as too large, Whim lowers it. A prompt rejected as too long makes Whim compact and lower its budget.

Ollama cuts off a prompt that does not fit without saying so, and often loads models with a 4,096-token window. Whim loads the model to read the real number, and warns when it is small; set `OLLAMA_CONTEXT_LENGTH` for the Ollama server to raise it.

API keys are read only from environment variables (`--api-key-env VAR`, `WHIM_API_KEY`, or the preset's own variable). They are never stored in the config file and never accepted on the command line. A preset's variable is only used for that preset's exact origin: `--provider openai --base-url https://other.example/v1` does **not** send `OPENAI_API_KEY`, and it is never sent to a local server. Any key is refused over plain `http://` to a non-loopback host unless you pass `--allow-insecure-http`.

### ChatGPT plan

`whim login` uses OpenAI's [Sign in with ChatGPT for open-source apps](https://developers.openai.com/siwc/token-sharing-open-source): you approve Whim in your browser, and `--provider chatgpt` requests then count against your ChatGPT plan instead of API billing. Whim still runs its own agent loop and tools. `whim models` lists what your plan offers, `whim logout` revokes the sign-in (`--forget` also drops the app registration, to switch accounts), and usage is at <https://chatgpt.com/settings/usage>.

- Tokens are stored in `chatgpt-auth.json` next to your config file (owner-only on Linux and macOS; on Windows it relies on your profile folder's permissions) and are sent only to OpenAI. `--base-url` is refused for this provider. Whim's file tools refuse to open that file with any provider, but an approved shell command runs as you and can read it.
- **Not yet tried against OpenAI's live service.** The flow follows OpenAI's documentation and is tested against a local stand-in, so expect rough edges and please report them.
- The browser calls back to `127.0.0.1` on the machine running Whim, so signing in over SSH needs that port forwarded.
- Plan usage does not accept `--temperature`, `--seed` or `--max-tokens`, and always streams.
- Claude Pro and Max subscriptions are not supported: Anthropic [does not permit](https://code.claude.com/docs/en/legal-and-compliance#authentication-and-credential-use) other apps to sign users in with them or route requests through them. Use an Anthropic model through an API key (for example on OpenRouter) instead.

### Command rules

With `exec` set to `ask` (the default), commands you use all the time can run without a question:

```json
{
  "allow_commands": ["cargo test", "cargo clippy", "git status", "git diff"],
  "deny_commands": ["git push"]
}
```

- The same rules are available as `--allow-cmd PREFIX` and `--deny-cmd PREFIX` (repeatable), and as `/allow PREFIX` during a chat. An approval question also offers a matching prefix (`[p] always `cargo test …``) next to "this exact command". Rules added in a chat last for that session.
- A rule matches whole words from the start of a command. A command runs unasked only if every part of it is covered, so `cargo test && rm -rf x` still asks. Anything Whim can't judge from the words also asks: `$(...)`, variables, subshells, `&`, `VAR=x cmd`, and redirection to a file. `cd` into a subdirectory, `2>&1`, `/dev/null`, and piping into `head`, `tail`, `grep` or `wc` need no rule.
- A rule trusts the program with any arguments. `cargo test` runs the project's own code, and `git` includes `git push`, so keep prefixes narrow.
- `deny_commands` wins over everything, including `--exec allow`. It prevents mistakes; it is not a security boundary, because a command can be spelled in ways a prefix does not recognise.
- With no terminal to ask (CI, scripts), allowed commands run and all others are refused, and the model is told which ones it may use.
- Instead of `y` or `n` you can type what to do instead, and the model gets that as the reason.

### MCP servers

Whim connects to MCP servers over stdio or Streamable HTTP (protocol 2026-07-28 and the earlier `initialize`-based revisions). Configure them in the user config file under `mcp_servers` (or `mcpServers`):

```json
{
  "mcp_servers": {
    "fs": {"command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/home/me/notes"]},
    "github": {"url": "https://api.githubcopilot.com/mcp/", "bearer_token_env": "GITHUB_PAT"}
  }
}
```

Their tools appear as `mcp__<server>__<tool>` and need approval by default (`mcp` permission `ask`, settable per server or with `--mcp`). Whim normally connects at session start and loads schemas through `load_tools`. Set `"eager": true` for schemas in the first request. For occasional use, set `"defer": true` with a `tools` allowlist to [start a server on demand](docs/MCP.md#start-a-server-on-demand). Run `whim mcp` to connect to all configured servers and list their tools.

## What is implemented

**Tools** (core set, about 2 KB of JSON schema): `read`, `edit`, `write`, `find`, `exec`, `job`, and `load_tools`, which names and activates optional tools (currently `read_obs`). Optional tools are discoverable through the actual provider request, and can be loaded by the model with `load_tools`. Whim does not change the tool list on its own during a task, because that would discard the server's cached prompt.

**File safety and fidelity**
- Every path is canonicalized (symlinks, junctions) and must stay inside the workspace; this includes each file `find` discovers. Directory symlinks are never followed during search; file symlinks are only read when their target is inside the workspace.
- Files are opened without following a final symlink (`O_NOFOLLOW | O_NONBLOCK` on Unix, `FILE_FLAG_OPEN_REPARSE_POINT` on Windows), must be regular files (FIFOs and devices are skipped, not hung on), and after opening the path must still resolve inside the workspace to the same file (device+inode / volume+file index).
- Writes are atomic: an unpredictable temp file created with `O_EXCL`, fsync'd, then renamed. Permission bits are preserved.
- Edits operate on raw bytes: BOMs, CRLF line endings, invalid UTF-8 and unrelated content are preserved exactly; UTF-16 files (with BOM) round-trip; an LF snippet from the model matches a CRLF file.
- Reads and searches are incremental with per-line, per-file, hit-count and time limits, and honor `.gitignore`, `.ignore` and `.git/info/exclude`.

**Execution**
- Parallel read-only tools: when one model response asks for several `read`, `find` or `read_obs` calls in a row, they run at the same time (up to 8 at once). Edits, writes, shell commands and `load_tools` always run alone, in the order the model gave, after everything before them has finished. Results go back to the model, the event log and the terminal in call order, and the loop guard sees them in that order too; a repeated identical call waits for the first one's result. New tools run one at a time until they are added to an explicit allow-list.
- Explicit permission policy per capability: `exec` (shell) and `write` (file changes), each `allow`, `ask`, or `deny`. Defaults: `exec=ask`, `write=allow`. With no terminal to ask, `ask` means refuse.
- stdout and stderr are drained while the command runs into bounded head+tail buffers, so memory stays bounded however much a command prints.
- Cleanup is deterministic: when a command finishes, times out or is interrupted, its whole process group (Unix) or Job Object (Windows) is killed, including background jobs it started (`cmd &` does not outlive the call; use a background command for that). Unix uses `poll(2)` with no helper threads.
- Background commands: `exec` with `background: true` starts a dev server, watcher or other long-running program and returns after a second with its first output, or with the error if it failed at once. The `job` tool returns new output, can wait for a text such as `listening on`, and stops it. Up to 8 run at a time, and the newest 64 KB of output is kept for each. `/jobs` lists them and `/jobs stop <id>` ends one. They need the same approval as any command and all end with the session: on exit, Ctrl-C, Ctrl-\, SIGTERM and a closed terminal. If files change during or after the last test run while one is running, the task is reported as `unverified`, and also when the workspace is too large to compare (over 20,000 files).
- Environment variables whose names look like credentials are removed from child processes.

**Runtime**
- Reasoning from thinking models (`reasoning_content` or `reasoning`) is collected separately, never displayed and never sent back to the model. If a model finishes with no answer text and only reasoning, Whim can use that reasoning as the answer, labelled as such (`answer_from_reasoning` in `--json` output). Reasoning channels are not guaranteed to be user-facing, so this is on by default only for local (loopback) servers; set it with `--reasoning-answer on|off` or `"reasoning_answer": true|false` in the config file. Reasoning cut off by `max_tokens` is never used.
- When a task explicitly asks for only a value ("return only the endpoint", "reply with just the number", "no explanation") and the model's final reply looks explained (more than one line, more than six words, or Markdown bold), Whim asks the model once to restate its answer with nothing else. The restatement is the model's own text; Whim never trims or extracts the answer itself. It is used only if it is a finished, non-empty reply without tool calls; otherwise the original answer stands. It costs at most one extra turn, is recorded as `answer_format_retry` events, sets `answer_reformatted: true` in `--json` output, and can be turned off with `--answer-format-retry off` or `"answer_format_retry": false`. The system prompt also asks for exactly the requested format. Whether this improves results has not been measured yet.
- Streaming responses with incremental assembly of interleaved tool calls; defensive parsing of malformed responses; invalid tool-argument JSON is returned to the model as an error instead of being executed with empty arguments.
- Temporary provider failures (HTTP 408, 429, 502, 503, 504, 529, and lost connections to a remote server) are retried up to 3 times with a growing delay, or after the server's `Retry-After`. Set `--retries N` or `"retries"`, 0 to turn it off. Nothing is retried after answer text was shown.
- Deterministic loop guard: blocks an identical call that already failed when nothing has changed since, stops on repeated failures, low-yield search streaks, and error streaks. Commands are compared exactly (whitespace inside quotes matters).
- Progress indicator: while a model request is in flight, an interactive terminal shows one self-erasing stderr line, `waiting for model… 12s`, `thinking… ~300 tokens, 25s`, or `writing tool call… ~80 tokens, 31s`. It is built from byte counts only; reasoning text is never displayed. It updates at most every 200 ms, also while the server is still reading the prompt, and is off when stderr is not a terminal, in `--json` mode, and with `TERM=dumb`.
- Repetition stop: if the newest streamed output (answer text, reasoning, or tool-call arguments) is one block repeated back to back at least 4 times and at least 1,536 bytes in total, Whim closes the stream, keeps one copy of the text, runs none of that response's tool calls, and ends with status `repetition`. The check is exact (KMP over the last 4 KB, every 128 bytes), so near-repeats such as an incrementing counter are not caught, and a file the model writes that legitimately ends in many identical lines would be stopped too. Non-streamed responses are checked after they arrive.
- Reasoning models get the reasoning behind each tool call back with its result, under the same field name the server used, until the task ends. It is redacted like other text, dropped first when the context is compacted, and no longer sent if the server refuses it. It is stored in the session transcript but never displayed.
- `edit` matches exactly first. If that fails and `old` differs from exactly one place only by the same indentation on every line, the edit is applied with `new` shifted the same way, and the result says so.
- One `edit` call can change several places in a file: `more` lists further `old`/`new` pairs, applied in order, and `all: true` replaces every match. If one pair does not fit, none is applied and the error says which one.
- `read` returns whole lines in pages of up to 200 lines, sized to the context budget (4 to 16 KB), and names the line to continue from. One turn keeps up to about a quarter of the budget in full pages; reads past that are spilled like other outputs.
- Other large tool outputs are spilled to disk with a bounded preview; observation IDs are validated and only store-created IDs are readable.

**Context management**

Long sessions are kept inside the model's context window without an extra model call. Before each request Whim estimates the prompt size; above 85% of `context_budget` it compacts older history down to 60%, in stages that stop as soon as the prompt fits:

1. Old tool results become one-line stubs.
2. Long string arguments of old tool calls (whole-file `write` contents, large `edit` snippets) become stubs; the arguments stay valid JSON.
3. Whole old steps (a tool-call message and its results) are removed and replaced by one note listing each call and its outcome.

Everything removed is saved first and its stub or note names an id such as `obs_0001`, which `read` accepts as a path, so the model can read the exact text back (the full text stays on disk under the session directory). The system prompt and every user message are never removed. The last 6 messages are left alone unless the prompt would still exceed the budget, in which case only the latest step is protected. Role order stays valid for strict chat templates (no orphan tool results, no two assistant messages in a row).

- **Calibrated estimates.** The ~4 bytes/token estimate is corrected with the `prompt_tokens` the server reports for each request, so code-heavy prompts that tokenize densely are not underestimated.
- **Overflow recovery.** If the server still rejects a prompt as too long (OpenAI `context_length_exceeded`, llama.cpp "exceeds the available context size", "prompt is too long", and similar), Whim compacts harder, lowers the session's budget to below what failed, and retries, at most twice per turn.
- **`/compact [focus]`** in an interactive session asks the model for a summary of the conversation (goals, decisions, files changed, errors, next steps), replaces the history with it, and keeps the full earlier transcript retrievable with `read`. If the summary request fails, it falls back to the deterministic compaction above. **`/context`** shows the estimated prompt size against the budget.
- Every compaction is logged as a `compaction` event (stage counts, tokens before and after) and counted in `whim inspect`.
- Append-only JSONL event log and an atomically written transcript per session under `.whim/sessions/` (directory mode 0700, files 0600, `.whim/.gitignore` keeps them out of git). Known secret values are redacted from the event log, transcript, and tool output sent to the model.
- Resume: `whim continue` or `whim resume` reopens the most recent session (by last activity) with its full conversation; the interactive session then shows how many tasks it holds, the last task and the start of the last answer. `/sessions` lists saved sessions from inside a chat. Tool calls that started but have no recorded result are marked "result unknown" and are never re-executed automatically.
- No redirects are followed and no environment proxy is used for loopback servers, so prompts and keys only go to the configured endpoint. Ctrl-C is honored within ~50 ms even while connecting or during a stalled stream. Streamed responses are bounded in total size, tool-call count, and id/name length.

**Undo**

Before Whim's `edit` or `write` tool first changes a file in a task, the file's original content (or the fact that it did not exist) is saved in the session (`.whim/sessions/<id>/checkpoints/`, kept across resume). `/undo` in a chat, or `whim undo [SESSION]`, restores the files of the most recent task that changed files: edited files get their original content back and files the task created are removed. Run it again to step further back; `/checkpoints` lists what can be undone. The model is told about the undo with the next task, so it does not assume its edits are still there.
- If a file changed after Whim last wrote it (you edited it, or a shell command did), undo changes nothing and names the file; `--force` restores it anyway.
- Changes made by shell commands are not tracked or restored. Undo says how many commands ran during the task.
- An edit is refused if its original cannot be saved, so every change Whim's file tools make can be undone.

**Instruction files**

Whim adds project instruction files to the system prompt, the same files other coding agents read:
- `AGENTS.md` next to the user config file (your own preferences for every project), then
- `AGENTS.md` and `CLAUDE.md` in each directory from the repository root (the nearest parent with `.git`) down to the workspace. Outside a repository only the workspace root is searched.

Files are added in that order, so the most specific comes last. Duplicates (for example `CLAUDE.md` symlinked to `AGENTS.md`) are loaded once, and the total is capped at 32 KiB with a visible truncation marker. The loaded files are listed when a session starts and in `whim tools`, with their prompt size. They are model instructions only: they cannot change settings or permissions, and a repository file that resolves outside the repository (a symlink to a file elsewhere) is not loaded, so it cannot be sent to the model provider. Turn them off with `--no-instructions` or `"instructions": false`.

**Syntax check after each change**

After every `edit` or `write`, Whim parses the changed file. If the change broke it, the parser's message is added to the tool result, so the model can fix it in its next step. A file that already did not parse before the change is not reported.

- JSON is parsed by Whim itself. Python, JavaScript, Rust, Go, Ruby, PHP and shell files use `python3`, `node --check`, `rustfmt`, `gofmt`, `ruby -c`, `php -l` and `bash -n` when they are installed; other files are not checked. TypeScript and JSX are not covered.
- The file is only parsed, never run, and each parse is stopped after 3 seconds. These parsers run even with `exec=deny`. Turn the check off with `--syntax-check off` or `"syntax_check": false`.
- It finds text that does not parse. It does not find type errors, missing names or wrong behaviour, and it does not affect the verification status.

**Verification report**

Every task ends with a verification status that is separate from the model's own answer. It records what Whim observed, not what the model claims:

| Status | Meaning |
|---|---|
| `verified` | A recognised test command ran after the last file change and passed. |
| `failed` | The last test run after the last change failed or timed out. |
| `unverified` | Files changed, but no test ran after the last change, the test command ran no tests, or its result could not be read. |
| `no_changes` | No files changed and no tests ran. |

When a task is about to end as `unverified` and shell commands are allowed, Whim asks the model once to run the tests or exercise the change. Turn this off with `--verify-nudge off` or `"verify_nudge": false`.

It is shown after the answer (`verification: unverified (files changed but no test command ran ...)`), in the status line, in `--json` output (`verification`), in the event log, and in `whim inspect`. How it works:
- Whim never runs a command to verify anything itself; it only reads the tool calls the model made.
- Successful `edit` and `write` calls are changes. Shell commands are split into segments: known read-only commands (`cat`, `ls`, `grep`, `git diff`, ...) are ignored, and recognised test runners (pytest, unittest, `cargo test`, `go test`, `npm test`, jest, vitest, `make test`, `dotnet test`, rspec, `sh test.sh` and others) are test runs. Any other command is fingerprinted: Whim compares the path, size and modification time of every non-ignored file before and after it, and counts it as a change only if something differs (or if the tree is too large to fingerprint quickly).
- A test's exit status is used only when nothing after it in the same command can hide it. For `pytest | tail` or `cargo test || true`, Whim reads the runner's summary line instead, and reports `unverified` if there is none. A run that collected no tests is not `verified`.
- Add project-specific test commands with `--test-cmd "just test"` (repeatable) or `"test_commands": ["just test"]` in the user config.
- `verified` means the tests the model chose to run passed. It does not mean the change is correct or that the tests are adequate.

## Limitations

- **`exec` is not sandboxed.** An approved command runs with your full user privileges, filesystem and network access. Workspace path checks apply only to Whim's own file tools. Use `exec=ask` (the default) and read each command, or `exec=deny`.
- A command given to `--until` or `/until` runs without a question, also with `exec=deny`, because you typed it. It runs code the model may just have changed.
- Path checks cannot defeat a concurrent process running as you that swaps directories between check and use; they prevent accidents and model mistakes, not a local attacker.
- Secret redaction only covers values Whim knows about (credential-looking environment variables and the configured API key).
- Search skips files over 4 MiB and UTF-16 files; edits are limited to files up to 8 MiB.
- Token counts in the CLI are estimates (~4 bytes/token, calibrated against server-reported usage once a request has been answered). Compaction keeps the estimate under the budget; it cannot know a server's window in advance, so set `--context-budget` to your model's window minus room for `--max-tokens`, or rely on overflow recovery.
- Automatic compaction is deterministic and drops detail: the stub or note is all the model sees of an old step unless it reads the stored text back. Model-written summaries only happen on `/compact`. Whether either helps task completion has not been measured.
- Automated tests use a scripted provider and in-process HTTP servers. The recorded real-model runs all used a local llama.cpp server on Linux. No hosted provider has been validated end to end yet, and differences in how providers implement streaming and tool calls may surface rough edges.
- CI runs the full test suite on Linux, Windows and macOS, with Windows-specific tests for process cleanup (Job Object), timeouts, cancellation and quoting; the Unix-specific symlink, FIFO and permission-bit tests do not run on Windows, and Whim has not yet been used day to day on Windows or macOS.
- If Whim itself is killed with SIGKILL on Unix, its background commands keep running.
- In the Windows console a multi-line paste is recognised by its speed, which is not covered by an automated test.
- A process that deliberately escapes with `setsid` (Unix) is not killed; Whim stops reading its output after a short grace. On Windows there is a brief window between spawning a command and adding it to the Job Object.
- Ctrl-C closes the connection of a request in progress, except while its server name is being resolved or the TCP connection is being opened; that thread ends within the connect timeout and sends nothing to the terminal.
- Raw reasoning text from thinking models is never displayed. Interactive terminals show a self-erasing progress line (phase, estimated token count, and elapsed time) while waiting or thinking; non-interactive stderr, `--json` mode, and `TERM=dumb` omit it.
- Delegation is explicit and runs one task at a time. A worktree shares Git metadata and offers no OS sandbox. MCP support covers tools only (no OAuth sign-in, resources, prompts, sampling or elicitation). See [docs/MCP.md](docs/MCP.md).
- Undo covers only Whim's own `edit`/`write` tools, not files changed by shell commands or MCP tools.

## Measurements so far

On the Linux cloud development container, comparing the release binary with the Python v0.1.0 runtime it replaced: `whim tools` (startup, no model call) took a median of **1.4 ms vs 89 ms** over 20 runs, with peak RSS of about **13 MB vs 22 MB**. Startup and RSS say nothing about agent task completion. An initial Stage 3 local-model comparison against OpenCode 2.6.4 (15 tasks, Qwen3.5 9B on CPU, single machine) is recorded in [evaluation/s3](evaluation/s3/README.md); hosted models and broader workloads have **not** been measured for v0.2.0.

A first end-to-end smoke test on three real coding tasks (a Python bug fix, a multi-file Python feature, a Rust bug fix) is recorded in [evaluation/real-tasks](evaluation/real-tasks/README.md): with Qwen3.5 9B on CPU, Whim completed and verified all three; with Qwen3 4B, one. One run per task, so this is not a success rate.

MCP: with two Node.js MCP servers configured, a `whim run` against a stub model took a median of 512 ms instead of 3 ms, mostly server start-up and shutdown; see [docs/MCP.md](docs/MCP.md#measured-cost). No task results with MCP tools have been measured.

## Unverified hypotheses

These motivate the design but are not established results:
- Compacting context in infrequent batches (hysteresis) invalidates the server's prefix cache less often than compacting a little every turn.
- A small core tool set with on-demand optional tools improves tool-call accuracy, especially for smaller models (the Stage 1 and 2 research used small local models, so this is untested on hosted models).
- Blocking identical failed calls before execution saves model turns without hurting completion.

## Development

```sh
cargo test                 # unit, integration and CLI tests; no model or network needed
cargo clippy --all-targets
cargo fmt --check
```

Tests use a scripted provider and in-process HTTP servers; they never run inference. CI (`.github/workflows/ci.yml`) runs fmt, clippy, tests on Linux/Windows/macOS, an MSRV check, `cargo audit` and the evaluation harness tests. A separate workflow (`desktop.yml`) builds the Windows app and drives it against a stub model server. Regression tests for the PR #2 review findings live in `tests/tools.rs`, `tests/agent.rs`, `tests/provider_http.rs` and the module unit tests.

## Project documents

- [Security and privacy](docs/SECURITY.md): threat model and the current implementation's guarantees.
- [On-demand workflows](docs/WORKFLOWS.md), [MCP servers](docs/MCP.md), [Desktop app](desktop/README.md).
- [Decision log](docs/DECISIONS.md), [Architecture](docs/ARCHITECTURE.md), [Product specification](docs/PRODUCT_SPEC.md), [Roadmap](docs/ROADMAP.md).
- Research record: [Research synthesis](docs/RESEARCH.md), [Competitive landscape](docs/COMPETITIVE_LANDSCAPE.md), [Evaluation protocol](docs/BENCHMARKS.md), [Sources](docs/REFERENCES.md), [evaluation/](evaluation/README.md).

## Non-goals

- Hosting inference or an agent platform for other people.
- Favoring local or hosted models. Whim should work equally well with either.
- Claiming offline behavior while requiring a hosted model.
- Winning benchmarks by truncation, skipped verification or unsafe permissions.
- Claiming improvements that have not been measured on matched workloads.

**License:** [Apache 2.0](LICENSE).
