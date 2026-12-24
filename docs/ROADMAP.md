# Roadmap

Whim aims to be a coding agent people can rely on every day: correct and safe first, then complete, then fast. This is a plan, not a promise. It has no dates. It was last updated against `main` at `2afb948` (December 2026).

**Ordering rule:** if people would not use Whim without something, it comes before speed work. Features that cost something are paid for only when used.

## Where Whim is today

Version 0.2.0. CI passes on Linux, Windows and macOS. In `main`:

- **Core loop:** streaming, parallel read-only tools, loop and repetition guards, retries, goal loop (`--until`).
- **Editing:** multi-change `edit`, diffs, syntax check, undo, verification report.
- **Context:** staged compaction, overflow recovery, `/compact`, instruction files.
- **Sessions and terminal:** resume, fork, line editor, command approval rules, background commands.
- **Extensions:** MCP tools, user skills, one-at-a-time delegation in Git worktrees, language server navigation, repository maps, images.
- **Providers:** any OpenAI-compatible endpoint, plus ChatGPT plan sign-in, which has not been tried against OpenAI's live service.
- **Desktop app:** an early [Windows app](../desktop/README.md), unreleased, tested only against a stub model server.
- **License:** Apache 2.0.

Most of this is tested against stub providers only. Its effect on real task success and cost is unmeasured.

## Next: v0.3, a desktop app on a dependable core

User experience decides whether a product gets used, so the desktop app is a top priority. The app targets Windows first and ships through the Microsoft Store. The terminal client stays on all three systems.

### Desktop app

| Item | Done when |
|---|---|
| Design the main flows: setup, a task, approvals, diffs, undo, sessions | Done: screens in [desktop/screens](../desktop/screens) |
| A stable interface between the runtime and a UI ([`whim::host`](../src/host.rs)) | Done: the app and the CLI build the same agent, with the same permission rules |
| UI framework: Tauri 2, chosen on 2026-12-24 ([measurements](../prototypes/desktop-shell/README.md)) | Done. The slow first launch still needs checking on a real PC |
| First usable app | A new user can set up a provider and complete a task without a terminal. Built, but no real model has been run through it |
| Close the gaps listed in the [app's README](../desktop/README.md#not-done-yet) | Images, `/compact`, check commands, reasoning effort, diffs in reopened sessions and ChatGPT sign-in work in the app |
| Microsoft Store release, as an MSIX package | The app installs from the Store on a clean Windows machine |

There is no budget for signing certificates. The [Store re-signs MSIX packages for free](https://learn.microsoft.com/windows/apps/package-and-deploy/code-signing-options), so Store installs show no SmartScreen warning. It does not do that for MSI or EXE installers. Tauri [builds only those two](https://v2.tauri.app/distribute/microsoft-store/), so choosing it means adding an MSIX step, for which Microsoft documents a [tool](https://learn.microsoft.com/windows/apps/dev-tools/winapp-cli/guides/tauri). Direct downloads ship unsigned with checksums.

### Core the app depends on

| Item | Done when |
|---|---|
| Validate real providers end to end, hosted and local | At least one of each completes a multi-file task with tool calls, and the defects found are fixed. A local llama.cpp server has done so on Linux; no hosted provider or ChatGPT plan has |
| Replace research-era defaults (`llamacpp` fallback, 12,288-token context, 1,024 max tokens) | Done: provider, local model and token limits are [detected](../README.md#token-limits). Hosted providers still need a model name. Checked live against llama.cpp and Ollama only |
| Close known defects ([#4](https://github.com/EvanGribar/Whim/issues/4): HTTP cancel leaves a worker thread) | Regression test passes on all three systems |
| First binary release (the workflow exists, no tag yet) | Archives and checksums download and run on all three systems |
| Daily use on Windows and macOS | A week of real tasks, with the problems found filed or fixed |

## Then: v0.4, safe and complete

| Item | Why |
|---|---|
| OS sandbox for `exec` | An approved command currently has the user's full privileges. Linux and macOS first; Windows needs its own design |
| MCP OAuth sign-in | Servers that require it cannot be used today |
| Native provider APIs, where the OpenAI-compatible endpoint loses features | Whim speaks chat completions, and the Responses API only for ChatGPT plans |
| Web fetch as an optional tool | Reading docs currently needs a shell command or an MCP server |
| Syntax check for TypeScript and JSX | Common languages that are not covered |

The core tool schema is close to its tested 2,000-byte limit, so new tools load on demand.

## Later: v0.5, measurably better

- Bring the desktop app to macOS and Linux. Without a paid Apple developer account, macOS will warn on opening it.
- Resume the [Stage 4 evaluation](../evaluation/s4/PROTOCOL.md): freeze a commit, run Whim and the other agents on the sealed holdout, report uncertainty.
- Track tokens per successful task, wall time, CPU, memory and model calls, on equal models and settings.
- Turn off or remove features that do not earn their cost.
- Parallel delegation and plugin hooks, if real use shows the need.

Stage 3 stays as a regression suite only.

## Open questions

- **Leaderboards against zero spend.** The goal is to lead on speed, task success, token efficiency and resource use. Public leaderboards need paid inference, which the project does not currently buy. Unresolved.
- **Test access to hosted providers.** v0.3 needs an API key, for example for a free tier.

## Every milestone

Regression tests for each fix, CI green on all three systems, documented limitations, and no performance claim without a measurement. Negative results are kept.

The earlier research-first plan is in [RESEARCH_ROADMAP.md](RESEARCH_ROADMAP.md).
