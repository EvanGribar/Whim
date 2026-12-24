# Whim desktop

The Windows app: a [Tauri](https://tauri.app) window over the same runtime as
the terminal client. It is early and unreleased.

- `ui/` is the React front end. `npm run dev` shows it in a browser with made-up
  data (`?screen=setup`, `?theme=dark`).
- `src-tauri/` is the app. Events, approvals, cancel and undo come from
  [`whim::host`](../src/host.rs).
- `e2e/` drives the built app on Windows against a stub model server.
- Screens with demo data: [task](screens/task.png), [dark](screens/task-dark.png), [setup](screens/setup.png).

```sh
cd ui && npm install && npm run build
cd ../src-tauri && cargo run --release
```

Every CI run of the `desktop` workflow uploads `whim-desktop.exe`. It is not
signed, so Windows asks before running it. It needs the WebView2 runtime, which
Windows 11 includes.

## In the composer

- Attach, paste or drop images (up to 8 at once, 5 MiB each).
- **Check** takes a command that runs after each task until it passes, like
  `--until`. It runs without approval, though deny rules still apply.
- The effort menu sets the reasoning effort; "Default effort" keeps the config
  file's.
- `/compact [focus]`, or the context ring, replaces the conversation with a
  summary.

For a ChatGPT plan, choose "ChatGPT plan" in setup and continue in the browser.
The terminal client and the app share that sign-in.

It reads the same config file, environment variables and instruction files as the
terminal client. API keys typed in the app are kept in Windows Credential Manager,
one per server, and are never written to a file.

## Not done yet

- No real model has been run through the app; the test uses a stub server.
- One task at a time, and the sidebar lists one project's sessions.
- ChatGPT sign-in has not been tried against the real service.
- A session last used from the terminal reopens with its messages and tool calls
  only, without diffs or check results.
- No installer or Store package yet, and the slow first launch is unchecked on a real PC.
