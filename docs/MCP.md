# MCP servers

Whim is a Model Context Protocol (MCP) client. Servers you configure are started with each session, and their tools become available to the model as `mcp__<server>__<tool>`, under Whim's permission policy.

## Configure

Servers go in the **user config file** only (see `whim config` for its path). Workspace files can never add a server, so a cloned repository cannot start processes or point Whim at a service.

```json
{
  "mcp_servers": {
    "fs": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/home/me/notes"]
    },
    "github": {
      "url": "https://api.githubcopilot.com/mcp/",
      "bearer_token_env": "GITHUB_PAT",
      "permission": "ask"
    },
    "docs": {
      "url": "http://127.0.0.1:9000/mcp",
      "permission": "allow",
      "eager": true
    }
  }
}
```

The key `mcpServers` is accepted too, so entries from other clients can be pasted as they are.

| Key | Applies to | Meaning |
|---|---|---|
| `command`, `args` | stdio | Program to start. On Windows, `npx`, `uvx` and other `.cmd`/`.exe` launchers are found through `PATH`/`PATHEXT`. |
| `env` | stdio | Literal environment values for the server. |
| `env_vars` | stdio | Names of variables to pass through from Whim's environment. |
| `cwd` | stdio | Working directory, relative to the workspace (default: the workspace root). |
| `url` | http | Streamable HTTP endpoint. Redirects are not followed. |
| `bearer_token_env` | http | Variable holding a token sent as `Authorization: Bearer ...`. |
| `headers` | http | Extra headers (treated as secrets, never printed). |
| `type` | both | `stdio` or `http`; inferred from `command`/`url` when omitted. |
| `permission` | both | `allow`, `ask` or `deny` for this server's tools (default: the global `mcp` setting, itself `ask`). |
| `eager` | both | Send this server's tool schemas from the first request instead of on demand (see below). |
| `tools`, `exclude_tools` | both | Allow-list / deny-list of the server's tool names. |
| `startup_timeout_secs`, `timeout_secs` | both | Defaults 30 and 120. |
| `disabled` | both | Keep the entry but do not start it. |

Server names may use letters, digits, `-`, and single `_` between them (they become part of tool names).

Check a configuration with `whim mcp` (or `whim mcp --json`): it starts every server, prints its protocol version, start time and tools, and exits non-zero if any server fails. `whim config` lists the configured servers. `--no-mcp` starts none; `--mcp allow|ask|deny` sets the permission for all servers for one run.

## Permissions and trust

- MCP tools are their own capability, `mcp`, separate from `exec` and `write`. The default is `ask`: Whim shows the tool name and its arguments before each call; "always" approves that tool for the rest of the session. With no terminal to ask (for example `whim run` in a script), `ask` means refuse, as with `exec`.
- Tool annotations such as `readOnlyHint` are untrusted server claims and do not change permissions.
- Server processes get Whim's environment **minus** variables whose names look like credentials (`*_TOKEN`, `*_KEY`, ...). Give a server a secret explicitly with `env` or `env_vars`.
- HTTP credentials (`bearer_token_env`, `headers`) are refused over plain `http://` to a non-loopback host unless `allow_insecure_http` is set.
- Tool descriptions and results are untrusted text. Results are redacted for known secrets like any other tool output.
- A server's tool can never replace a built-in tool: a clashing name is skipped.

## Context use

By default a server's tools are **optional tools**: the model sees their names in the `load_tools` description and activates the ones it needs, so connected servers do not add their full schemas to every request. Set `"eager": true` for a server whose tools should be available from the first request. Measured on one setup (the official `server-filesystem` and `server-everything`, 27 tools): the tools array of the first request was 2,334 bytes with on-demand loading, 14,999 bytes with `eager`, and 1,492 bytes with no servers. Whether on-demand loading helps or hurts task success has not been measured.

## Verification

Calls to tools of a local server (stdio, or HTTP on loopback) may change files, so Whim fingerprints the workspace around them, as it does for shell commands. If files changed, the call counts as a change in the verification report. Calls to remote servers are not counted as workspace changes.

## Protocol support

- Revisions: **2026-07-28** (stateless) and the `initialize`-based revisions **2024-11-05 to 2025-11-25**. Whim probes with `server/discover` and falls back to `initialize` as the specification describes for clients that support both. A server that answers the probe late (slow start) is still recognized.
- Transports: **stdio** and **Streamable HTTP** (JSON and SSE responses, `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name`, `x-mcp-header` parameters with Base64 encoding; legacy `Mcp-Session-Id` sessions, re-initialized once if the server expires them, and ended with `DELETE`).
- Tools: paginated `tools/list`, `tools/call`, text, structured, resource and resource-link results. Images and audio are summarized, not passed to the model. Results over 256 KiB are cut.
- Lifecycle: servers start in parallel when a session starts; a server that fails to start is reported and skipped. A stdio server that crashes is restarted on its next call (the crashed call is reported as failed, never retried). Cancelling a turn (Ctrl-C) sends `notifications/cancelled`. Servers run in their own process group (Unix) or a new process group and Job Object (Windows), so Ctrl-C does not kill them, and they are stopped when the session ends: stdin is closed, then the server is killed after 1.5 s if still running.

Not supported yet: OAuth sign-in (use a token with `bearer_token_env` where the server accepts one), resources and prompts as features of their own, sampling, elicitation and roots (Whim declares no client capabilities, and a tool that asks for input fails with a clear error), list-change subscriptions (tools are listed once per session), server `instructions` in the prompt (shown by `whim mcp`), and the deprecated HTTP+SSE transport. An HTTP call cancelled mid-stream leaves its worker thread until the server answers or the read times out (the same limitation as model requests, issue #4).

## Measured cost

On the Linux cloud development container, `whim run` against a local stub model server: median **3 ms** with no MCP servers and **512 ms** with the two Node.js servers above (7 runs each). Of that, starting both servers and listing their tools took about 145 ms (they start in parallel), and most of the rest is waiting for the servers to exit at the end of the session, which depends on the server (`server-everything` took about 350 ms). Whim's own resident memory rose from about 5.0 MB to 6.3 MB with both servers connected; the Node.js server processes are not included in that figure. Nothing about task success with MCP tools has been measured.
