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
