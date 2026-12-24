# Desktop shell prototype

The design screens in a Tauri shell and an Electron shell, to choose the UI
framework. The `desktop-shell` workflow builds both, packs each as an unsigned
MSIX and measures them. Neither shell talks to the Whim runtime yet.

## Results (2026-12-24, commit's CI run)

Windows Server 2025 VM on GitHub Actions, 4 logical CPUs, 16 GB RAM. Ranges
cover two or three passes of 11 launches each, run in both orders.

| | Tauri 2.13 | Electron 45.8 |
|---|---|---|
| MSIX download | 2.2 MB | 156.2 MB |
| Installed | 4.8 MB | 358.6 MB |
| Memory, private working set of all processes | 72 to 73 MB | 69 to 72 MB |
| Start to rendered page, median of later launches | 526 to 713 ms | 267 to 363 ms |
| First launch of the job's first pass of that shell | 6.5 to 12.1 s | 0.4 to 1.1 s |

Limits: a server VM without a GPU, not a user's PC. The Electron build is not
trimmed (all locales are included). Tauri uses the machine's WebView2 runtime,
which is why it is small; its slow first launch is probably WebView2 setting up
on a fresh machine, which was not isolated. Nothing was installed from the MSIX.
The Store has not seen either package.

## Decision: Tauri 2 (2026-12-24)

Evan asked for the best option, not limited to the two measured.

- **Electron:** starts faster, but is about 70 times the download for about the same memory.
- **Native Rust toolkits (GPUI, Slint, egui, Iced):** not measured. They might use
  less memory or start faster. The screens would have to be rebuilt, and this app
  is mostly selectable text and diffs that screen readers must handle, which a web
  view already does. A [comparison by GPUI Kit](https://gpui-kit.com/docs/comparison/)
  says GPUI accessibility needs per-app validation, Iced's is still open work, and
  a minimal GPUI binary is about 12 MB, larger than this whole Tauri shell.
- **WinUI 3:** Windows only, and not Rust, so macOS and Linux would need a second app.

Open: the slow first launch. Check it on a real PC, and if it shows there, paint a
native window background before the web view is ready
([Microsoft's guidance](https://learn.microsoft.com/microsoft-edge/webview2/concepts/performance)).
Revisit the choice if memory or startup misses the goal once the runtime is connected.
