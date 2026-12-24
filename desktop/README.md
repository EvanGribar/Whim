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

Releases carry an installer, linked from the top-level README. To try an
unreleased build, every CI run of the `desktop` workflow uploads the installer
(`whim-desktop-installer`) and the bare `whim-desktop.exe`. Neither is
code-signed, so Windows asks before running it. It needs the WebView2 runtime, which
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

## Updates

The installed app looks for a newer release when it opens and every six hours,
downloads it, checks its signature and then offers **Restart to update**. Nothing
is installed until that is pressed, and not while a task is running.

Store installs are updated by the Store, so the app does nothing there. The bare
`whim-desktop.exe` from CI never updates itself.

## Releasing

[Release Please](https://github.com/googleapis/release-please) keeps a release
pull request open with the next version and changelog. Merging it tags the
version, which builds the installer along with the terminal client. The release
stays a draft until every file is attached. If a build fails, re-run it from the
Actions tab.

Only `feat:` and `fix:` titles (or ones marked breaking with `!`) appear in the
changelog and raise the version. Squash merge pull requests with such a title, so
each change is listed once. The repository setting **Actions > General > Allow
GitHub Actions to create and approve pull requests** has to be on.

Updates need a signing key, made once
(this is free and is not a Windows code-signing certificate). From a clone of the
repository, with Node and the [GitHub CLI](https://cli.github.com):

```powershell
npx @tauri-apps/cli signer generate -w whim-update.key
Get-Content -Raw whim-update.key | gh secret set TAURI_SIGNING_PRIVATE_KEY
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD   # paste the password you chose
Get-Content -Raw whim-update.key.pub | gh variable set WHIM_UPDATE_PUBKEY
```

Keep a copy of `whim-update.key` and its password somewhere safe, outside the
repository. If they are lost, installed copies can no longer be updated and have
to be reinstalled by hand. A release built without the key has an installer that
does not update itself.

## Not done yet

- No real model has been run through the app; the test uses a stub server.
- One task at a time, and the sidebar lists one project's sessions.
- ChatGPT sign-in has not been tried against the real service.
- A session last used from the terminal reopens with its messages and tool calls
  only, without diffs or check results.
- No Store package yet, and the slow first launch is unchecked on a real PC.
