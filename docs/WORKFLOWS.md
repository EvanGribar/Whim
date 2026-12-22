# On-demand workflows

Ordinary sessions keep the existing core tools and prompt. These features run when requested. No language server, embedding model, background indexer or additional provider is required for normal use.

## Inspect code before editing

```sh
whim map payment
whim tests src/payment.py
whim run --map "fix payment validation"
whim plan "trace payment validation and propose a fix"
```

- `map` and `tests` run locally. Their chat equivalents are `/map` and `/tests`. Pass `--json` to see scanned and reused counts. `--map` attaches up to 4 KiB of untrusted outline text to a task. Recheck the source before editing.
- The outline recognizes common declaration and import patterns. Ranking uses path words, symbol names, and imports. The test selector suggests files by name, direct imports, and inline tests. It can miss dynamic or transitive dependencies and does not run tests or count as verification.
- On demand, Whim walks non-ignored paths, reusing entries in `.whim/outline-v1.json` with unchanged size and modification time. This metadata check can miss changes that preserve both. Use `--no-persist` to rebuild in memory without reading or updating the cache. The cache records names, line positions and import words. Limits include 20,000 files, 5 seconds of traversal, 512 KiB per source file, 64 MiB of fresh source and 8 MiB of disk cache. An incomplete scan is marked partial.
- `plan` and `/plan TASK` restrict one task to read, find, observation retrieval and tool discovery. The next ordinary message can implement changes. Standalone planning skips MCP startup. Chat planning leaves existing background jobs and servers alone. Session logs and requested caches can still be written.

## Navigate with an installed language server

```sh
whim nav definition src/main.cpp 12 8 --lsp-server /usr/bin/clangd
whim nav references src/main.cpp 12 8 --lsp-server /usr/bin/clangd
whim chat --lsp-server /usr/bin/clangd
```

Use an absolute executable path and repeat `--lsp-arg` for arguments. Actions are `definition`, `references`, `hover` and `callers`. Input lines and UTF-16 columns start at 1. Output uses the server's zero-based positions. Callers uses the first hierarchy item. Results depend on project setup, server support and indexing progress. The input is limited to a 1 MiB UTF-8 file inside the workspace. Output is clipped to 16,384 bytes.

A direct `nav` command launches the program you specify. In an agent session the flag adds the `navigate` tool and the server starts only on the first approved call, then stays available until exit. Agent calls use the global MCP permission (default ask) and local workspace verification. Trust both the server and project before enabling this. A language server may run build scripts, read dependencies outside the workspace and return source text to the model. Whim supplies a filtered environment and does not install servers.

## Skills and routing

Put each user skill in `skills/NAME/SKILL.md` next to your user config file. Use letters, digits, underscores or hyphens for the directory name. The file should contain UTF-8 instructions up to 16 KiB. Whim reads only the named skill and sends its instructions as part of the user message, which may persist in history. Do not include credentials. Skills cannot change permission settings or automatically run bundled scripts.

```sh
whim run --skill review "review this change"
WHIM_FAST_MODEL=small whim run --route auto -m large "explain the parser"
```

In chat use `/skill review TASK`. Routing applies to a single task on the configured endpoint. `strong` uses the configured model, `fast` uses `WHIM_FAST_MODEL`, and `auto` chooses fast for requests of at most 240 bytes starting with list, find, locate, summarize, explain or describe. All other requests use the configured model. This heuristic does not infer pricing or send a classification request. The selected model is printed to stderr.

## Branch, rewind and inspect

```sh
whim fork SESSION
whim undo SESSION --file src/app.rs
whim undo SESSION --checkpoint 3
whim profile SESSION
```

- Omit SESSION to use the most recent saved session. `/fork` prints a resume command for the new session and leaves the current chat open. The new session has its own copy of the transcript and observations, a fresh event log and no parent undo history. Both sessions use the same files. Copy time and disk cost scale with the saved data.
- `/restore PATH` undoes the last tracked change to one file. `/rewind ID` restores through the specified checkpoint, inclusive. Use `/checkpoints` to find IDs. The CLI accepts both filters together. Other files remain undoable. Conflicts are checked before restoring, including intervening changes between tasks. Avoid `--force` unless overwriting changes is intentional. File writes are atomic individually, and an I/O failure can leave a multi-file restore partially applied. Shell, language server and MCP edits are outside checkpoint coverage.
- `/profile` reports peak provider prompt tokens, repeated read arguments, failures, output bytes and elapsed time from the session log. Observed tool times can include approval and overlap for parallel calls. Repeated reads are candidates for inspection. The profiler does not remove any context or contact a provider.

## Worktrees and delegation

```sh
whim worktree experiment
whim delegate fix-parser "fix the parser and add regression tests"
git worktree list
```

Run at a trusted Git repository root. Each command creates a sibling directory named `REPO-whim-NAME` on a new `whim/NAME` branch from HEAD. Uncommitted changes stay in the original checkout. Git hooks are disabled during creation. Git filters and project configuration can still run code.

`delegate` and `/delegate NAME TASK` start a fresh agent in the new worktree and wait for its result. It uses the selected provider and write policy, with at most 12 turns, no shell, no MCP, no automatic syntax subprocesses and no nested delegation tool. It receives the task and applicable instructions, without the parent conversation. Provider usage is additional. Inspect and test the worktree yourself before integrating. Whim leaves changes uncommitted and keeps the worktree even on failure. Use normal Git worktree commands to manage it. This isolates working files only. The Git repository and operating system account are shared.

## Default-path measurement

On Windows, 101 shuffled release runs per case against a loopback stub gave a median of 18.98 ms with session persistence (baseline 18.96 ms) and 14.24 ms without persistence or instructions (baseline 14.53 ms). The benchmark checked that the first request's messages and tool definitions matched across both builds. The tool array was 1,750 bytes. The executable grew from 6,264,832 to 6,675,968 bytes.

These measurements compare the full feature branch with the source tree of main at 486820d. They cover process launch through exit with an empty workspace and no configured servers. They do not measure real model quality, memory use, or the costs of activating individual features.

```sh
cargo build --locked --release --bin whim --example mcp_fake_server
python evaluation/mcp_startup.py target/release/whim.exe target/release/examples/mcp_fake_server.exe --baseline PATH_TO_OLD_WHIM --defaults-only --runs 101
```
