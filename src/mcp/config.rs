//! MCP server configuration: the on-disk shape and its validated form.
//!
//! Servers are configured only in the user config file, never by the
//! workspace: a repository must not be able to start processes or point Whim
//! at a remote service. The on-disk shape accepts the common `mcpServers`
//! layout (`command`/`args`/`env`, or `url`) so existing entries can be pasted.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;

use crate::permissions::Mode;
use crate::provider::{is_loopback_url, key_allowed_for};
use crate::secret::Secret;

pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// One entry of `mcp_servers` (alias `mcpServers`) in the user config file.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerFile {
    /// `stdio` or `http` (also `streamable-http`, `streamableHttp`). Inferred
    /// from `command`/`url` when omitted.
    #[serde(rename = "type")]
    pub transport: Option<String>,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// Literal environment values for the server process.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Names of variables passed through from Whim's environment. Secret-looking
    /// variables are otherwise withheld from server processes.
    #[serde(default)]
    pub env_vars: Vec<String>,
    /// Working directory (default: the workspace root).
    pub cwd: Option<String>,
    pub url: Option<String>,
    /// Extra HTTP headers (values are treated as secrets).
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Environment variable holding a bearer token for `Authorization`.
    pub bearer_token_env: Option<String>,
    #[serde(default)]
    pub disabled: bool,
    /// `allow` | `ask` | `deny` for this server's tools (default: the `mcp` setting).
    pub permission: Option<String>,
    /// Expose this server's tools from the first request instead of through `load_tools`.
    #[serde(default)]
    pub eager: bool,
    /// Advertise allow-listed names without connecting until load_tools requests one.
    #[serde(default)]
    pub defer: bool,
    /// Only these tools (server-side names) are offered to the model.
    pub tools: Option<Vec<String>>,
    /// Tools (server-side names) that are never offered to the model.
    #[serde(default)]
    pub exclude_tools: Vec<String>,
    pub startup_timeout_secs: Option<f64>,
    pub timeout_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransportConfig {
    Stdio {
        command: String,
        args: Vec<String>,
        /// Explicit variables (literal values and passed-through names).
        env: Vec<(String, Secret)>,
        cwd: Option<String>,
    },
    Http {
        url: String,
        headers: Vec<(String, Secret)>,
        bearer: Option<Secret>,
        bearer_env: Option<String>,
    },
}

/// A validated server entry.
#[derive(Debug, Clone, PartialEq)]
pub struct McpServerConfig {
    pub name: String,
    pub transport: TransportConfig,
    pub permission: Option<Mode>,
    pub eager: bool,
    pub defer: bool,
    pub tools: Option<Vec<String>>,
    pub exclude_tools: Vec<String>,
    pub startup_timeout: Duration,
    pub call_timeout: Duration,
}

impl McpServerConfig {
    /// A short description for status output (never includes secrets).
    pub fn describe(&self) -> String {
        match &self.transport {
            TransportConfig::Stdio { command, args, .. } => {
                let mut s = command.clone();
                for a in args {
                    s.push(' ');
                    s.push_str(a);
                }
                s
            }
            TransportConfig::Http { url, .. } => url.clone(),
        }
    }

    /// Whether the server runs on this machine (and so may touch the workspace).
    pub fn is_local(&self) -> bool {
        match &self.transport {
            TransportConfig::Stdio { .. } => true,
            TransportConfig::Http { url, .. } => is_loopback_url(url),
        }
    }
}

/// Server names become part of tool names (`mcp__<name>__<tool>`), which
/// providers restrict to `[A-Za-z0-9_-]`. A double underscore would make the
/// split between server and tool ambiguous, so `_` only joins alphanumeric runs.
pub fn valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.split('_').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn duration(secs: Option<f64>, default: Duration, what: &str) -> Result<Duration, String> {
    match secs {
        None => Ok(default),
        Some(s) if s.is_finite() && s > 0.0 && s <= 86_400.0 => Ok(Duration::from_secs_f64(s)),
        Some(s) => Err(format!(
            "{what} must be between 0 and 86400 seconds (got {s})"
        )),
    }
}

/// Validate the configured servers. Disabled entries are dropped.
pub fn resolve_servers(
    file: &BTreeMap<String, McpServerFile>,
    env: &dyn Fn(&str) -> Option<String>,
    allow_insecure_http: bool,
) -> Result<Vec<McpServerConfig>, String> {
    let mut out = Vec::new();
    for (name, f) in file {
        if f.disabled {
            continue;
        }
        let err = |m: String| format!("mcp server {name:?}: {m}");
        if !valid_server_name(name) {
            return Err(err(
                "names may use letters, digits, '-' and single '_' between them (max 32)".into(),
            ));
        }
        if f.defer {
            if f.eager {
                return Err(err("defer and eager cannot both be true".into()));
            }
            if !f
                .tools
                .iter()
                .flatten()
                .any(|t| !t.is_empty() && !f.exclude_tools.contains(t))
            {
                return Err(err(
                    "defer requires at least one allowed name in tools".into()
                ));
            }
        }
        let kind = match (f.transport.as_deref(), &f.command, &f.url) {
            (Some("stdio"), _, _) | (None, Some(_), None) => "stdio",
            (Some("http" | "streamable-http" | "streamableHttp"), _, _) | (None, None, Some(_)) => {
                "http"
            }
            (Some("sse"), _, _) => {
                return Err(err(
                    "the deprecated HTTP+SSE transport is not supported; use the server's Streamable HTTP endpoint".into(),
                ));
            }
            (Some(t), _, _) => {
                return Err(err(format!("unknown type {t:?} (expected stdio or http)")));
            }
            (None, Some(_), Some(_)) => {
                return Err(err("set either command or url, not both".into()));
            }
            (None, None, None) => {
                return Err(err("needs a command (stdio) or a url (http)".into()));
            }
        };
        let transport = if kind == "stdio" {
            let command = f
                .command
                .clone()
                .filter(|c| !c.trim().is_empty())
                .ok_or_else(|| err("stdio servers need a command".into()))?;
            if f.url.is_some() || !f.headers.is_empty() || f.bearer_token_env.is_some() {
                return Err(err(
                    "url, headers and bearer_token_env apply only to http servers".into(),
                ));
            }
            let mut vars: Vec<(String, Secret)> = f
                .env
                .iter()
                .map(|(k, v)| (k.clone(), Secret::new(v.clone())))
                .collect();
            for k in &f.env_vars {
                if let Some(v) = env(k) {
                    vars.push((k.clone(), Secret::new(v)));
                }
            }
            TransportConfig::Stdio {
                command,
                args: f.args.clone(),
                env: vars,
                cwd: f.cwd.clone(),
            }
        } else {
            let url = f
                .url
                .clone()
                .ok_or_else(|| err("http servers need a url".into()))?;
            let lower = url.to_ascii_lowercase();
            if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                return Err(err(format!(
                    "url must start with http:// or https:// (got {url:?})"
                )));
            }
            if f.command.is_some()
                || !f.args.is_empty()
                || !f.env.is_empty()
                || !f.env_vars.is_empty()
                || f.cwd.is_some()
            {
                return Err(err(
                    "command, args, env, env_vars and cwd apply only to stdio servers".into(),
                ));
            }
            let bearer = match &f.bearer_token_env {
                Some(var) => {
                    Some(Secret::new(env(var).filter(|v| !v.is_empty()).ok_or_else(
                        || err(format!("environment variable {var} is not set")),
                    )?))
                }
                None => None,
            };
            let sends_secret = bearer.is_some() || !f.headers.is_empty();
            if sends_secret && !key_allowed_for(&url, allow_insecure_http) {
                return Err(err(format!(
                    "refusing to send credentials over unencrypted HTTP to {url}; use https:// (or allow_insecure_http)"
                )));
            }
            for k in f.headers.keys() {
                if k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err(err(format!("invalid header name {k:?}")));
                }
            }
            TransportConfig::Http {
                url,
                headers: f
                    .headers
                    .iter()
                    .map(|(k, v)| (k.clone(), Secret::new(v.clone())))
                    .collect(),
                bearer,
                bearer_env: f.bearer_token_env.clone(),
            }
        };
        out.push(McpServerConfig {
            name: name.clone(),
            transport,
            permission: f
                .permission
                .as_deref()
                .map(str::parse)
                .transpose()
                .map_err(err)?,
            eager: f.eager,
            defer: f.defer,
            tools: f.tools.clone(),
            exclude_tools: f.exclude_tools.clone(),
            startup_timeout: duration(
                f.startup_timeout_secs,
                DEFAULT_STARTUP_TIMEOUT,
                "startup_timeout_secs",
            )
            .map_err(err)?,
            call_timeout: duration(f.timeout_secs, DEFAULT_CALL_TIMEOUT, "timeout_secs")
                .map_err(err)?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> BTreeMap<String, McpServerFile> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn names() {
        for ok in ["github", "my-docs", "a_b", "x1_y2-z"] {
            assert!(valid_server_name(ok), "{ok}");
        }
        for bad in ["", "a__b", "_a", "a_", "a.b", "a b", &"x".repeat(33)] {
            assert!(!valid_server_name(bad), "{bad}");
        }
    }

    #[test]
    fn infers_transport_and_validates() {
        let env = |k: &str| (k == "TOK").then(|| "t0k".to_string());
        let s = resolve_servers(
            &parse(r#"{
                "fs": {"command": "npx", "args": ["-y", "srv"], "env": {"A": "1"}, "env_vars": ["TOK", "MISSING"]},
                "remote": {"url": "https://example.com/mcp", "bearer_token_env": "TOK", "permission": "allow", "timeout_secs": 5},
                "off": {"command": "x", "disabled": true}
            }"#),
            &env,
            false,
        )
        .unwrap();
        assert_eq!(s.len(), 2);
        let fs = s.iter().find(|s| s.name == "fs").unwrap();
        match &fs.transport {
            TransportConfig::Stdio { env, .. } => {
                let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
                assert_eq!(names, ["A", "TOK"]);
            }
            t => panic!("{t:?}"),
        }
        assert!(fs.is_local());
        let r = s.iter().find(|s| s.name == "remote").unwrap();
        assert_eq!(r.permission, Some(Mode::Allow));
        assert_eq!(r.call_timeout, Duration::from_secs(5));
        assert!(!r.is_local());
        assert!(!format!("{r:?}").contains("t0k"), "secrets must not print");
    }

    #[test]
    fn rejects_bad_entries() {
        let none = |_: &str| None;
        for (json, needle) in [
            (r#"{"a":{"command":"x","defer":true}}"#, "tools"),
            (
                r#"{"a":{"command":"x","defer":true,"tools":["a"],"exclude_tools":["a"]}}"#,
                "tools",
            ),
            (
                r#"{"a":{"command":"x","defer":true,"eager":true,"tools":["a"]}}"#,
                "eager",
            ),
            (r#"{"a__b": {"command": "x"}}"#, "names"),
            (r#"{"a": {}}"#, "needs a command"),
            (r#"{"a": {"command": "x", "url": "https://h"}}"#, "not both"),
            (r#"{"a": {"url": "ftp://h"}}"#, "http://"),
            (r#"{"a": {"type": "sse", "url": "https://h"}}"#, "HTTP+SSE"),
            (
                r#"{"a": {"url": "http://example.com/mcp", "headers": {"X-Key": "v"}}}"#,
                "unencrypted",
            ),
            (
                r#"{"a": {"url": "https://h", "bearer_token_env": "NOPE"}}"#,
                "not set",
            ),
            (
                r#"{"a": {"command": "x", "permission": "maybe"}}"#,
                "permission mode",
            ),
            (
                r#"{"a": {"command": "x", "timeout_secs": 0}}"#,
                "timeout_secs",
            ),
        ] {
            let e = resolve_servers(&parse(json), &none, false).unwrap_err();
            assert!(e.contains(needle), "{json}: {e}");
        }
        // Loopback HTTP may carry credentials.
        assert!(
            resolve_servers(
                &parse(r#"{"a": {"url": "http://127.0.0.1:9/mcp", "headers": {"X-Key": "v"}}}"#),
                &none,
                false
            )
            .is_ok()
        );
    }
}
