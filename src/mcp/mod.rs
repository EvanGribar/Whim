//! Model Context Protocol (MCP) client.
//!
//! Configured servers (user config only) start at session start or on demand,
//! in parallel, and their tools are registered as `mcp__<server>__<tool>`.
//! By default those tools are optional: the model sees their names in the
//! `load_tools` description and activates the ones it needs, so a server with
//! dozens of tools does not inflate every prompt. Calls go through the `mcp`
//! permission (default `ask`, settable per server).
//!
//! Supported: stdio and Streamable HTTP transports; protocol 2026-07-28 and the
//! `initialize`-based revisions 2024-11-05 through 2025-11-25; tools (list,
//! pagination, call, text/structured/resource results, `x-mcp-header`). Not
//! supported yet: OAuth sign-in, resources and prompts as their own features,
//! sampling/elicitation/roots (Whim declares no client capabilities), list
//! change subscriptions, and the deprecated HTTP+SSE transport.

pub mod client;
pub mod config;
pub mod http;
pub mod stdio;
pub mod transport;

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::permissions::Capability;
use crate::text;
use crate::tools::{ErrorClass, ExternalSpec, ExternalTool, ToolEnv, ToolOutput};
use client::Client;
use config::{McpServerConfig, TransportConfig};
use http::{HttpTransport, header_value};
use stdio::StdioTransport;
use transport::{McpError, Transport};

/// Largest tool result kept (longer output is cut, then spilled by the agent's
/// observation store as usual).
const MAX_RESULT_BYTES: usize = 256 * 1024;
const MAX_DESCRIPTION_CHARS: usize = 1024;
/// Provider function names are limited to 64 characters of `[A-Za-z0-9_-]`.
const MAX_TOOL_NAME: usize = 64;

/// A running (or restartable) connection to one configured server.
pub struct Server {
    pub cfg: McpServerConfig,
    workspace: PathBuf,
    client: Mutex<Option<Arc<Client>>>,
}

impl Server {
    pub fn new(cfg: McpServerConfig, workspace: &Path) -> Self {
        Self {
            cfg,
            workspace: workspace.to_path_buf(),
            client: Mutex::new(None),
        }
    }

    fn open(&self, cancel: Option<&AtomicBool>) -> Result<Client, McpError> {
        let transport: Box<dyn Transport> = match &self.cfg.transport {
            TransportConfig::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let dir = match cwd {
                    Some(c) => self.workspace.join(c),
                    None => self.workspace.clone(),
                };
                Box::new(StdioTransport::spawn(command, args, env, &dir)?)
            }
            TransportConfig::Http {
                url,
                headers,
                bearer,
                ..
            } => Box::new(HttpTransport::new(
                url,
                headers,
                bearer.as_ref(),
                self.cfg.call_timeout.max(self.cfg.startup_timeout) + Duration::from_secs(10),
            )),
        };
        Client::connect_cancellable(transport, self.cfg.startup_timeout, cancel)
    }

    /// The live client, reconnecting (restarting a stdio server) if it died.
    fn client(&self, cancel: Option<&AtomicBool>) -> Result<Arc<Client>, McpError> {
        let mut slot = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = slot.as_ref().filter(|c| c.alive()) {
            return Ok(c.clone());
        }
        let c = Arc::new(self.open(cancel)?);
        *slot = Some(c.clone());
        Ok(c)
    }

    fn reset(&self) {
        if let Some(c) = self.client.lock().unwrap_or_else(|e| e.into_inner()).take() {
            c.close();
        }
    }

    pub fn connect(&self) -> Result<Arc<Client>, McpError> {
        self.client(None)
    }

    pub fn call(
        &self,
        tool: &str,
        args: &Map<String, Value>,
        headers: &[(String, String)],
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Value, McpError> {
        let params = json!({"name": tool, "arguments": args});
        let mut retried = false;
        loop {
            let c = self.client(cancel)?;
            let deadline = Instant::now() + self.cfg.call_timeout;
            match c.request("tools/call", params.clone(), headers, deadline, cancel) {
                // An expired legacy HTTP session means the call was not processed.
                Err(e) if !retried && c.is_http_session_expired(&e) => {
                    retried = true;
                    self.reset();
                }
                Err(McpError::Closed(m)) => {
                    let diag = c.diagnostics();
                    self.reset();
                    return Err(McpError::Closed(if diag.is_empty() {
                        m
                    } else {
                        format!("{m}; server output: {}", text::clip(&diag, 600))
                    }));
                }
                r => return r,
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.reset();
    }
}

/// A tool as offered by a server, mapped to Whim's naming rules.
#[derive(Debug, Clone)]
pub struct RemoteTool {
    pub remote_name: String,
    pub local_name: String,
    pub description: String,
    pub parameters: Value,
    /// `x-mcp-header` annotations: property path and header name.
    pub header_params: Vec<(Vec<String>, String)>,
}

fn short_hash(s: &str) -> String {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    format!("{:06x}", h.finish() & 0xff_ffff)
}

/// `mcp__<server>__<tool>`, restricted to `[A-Za-z0-9_-]` and 64 characters.
pub fn local_tool_name(server: &str, tool: &str) -> String {
    let clean: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let prefix = format!("mcp__{server}__");
    let full = format!("{prefix}{clean}");
    if full.len() <= MAX_TOOL_NAME && clean == tool {
        return full;
    }
    // Changed or shortened names get a hash of the original, so two remote
    // names never collapse into one local name.
    let room = MAX_TOOL_NAME.saturating_sub(prefix.len() + 7);
    let cut: String = clean.chars().take(room).collect();
    format!("{prefix}{cut}_{}", short_hash(tool))
}

/// Make a server's input schema acceptable as a function `parameters` object.
fn parameters_of(tool: &Value) -> Value {
    let mut schema = match tool.get("inputSchema") {
        Some(Value::Object(m)) => Value::Object(m.clone()),
        _ => json!({"type": "object", "properties": {}}),
    };
    if let Some(m) = schema.as_object_mut() {
        m.remove("$schema");
        m.entry("type").or_insert(json!("object"));
        if m.get("type").and_then(Value::as_str) == Some("object") {
            m.entry("properties").or_insert_with(|| json!({}));
        }
    }
    schema
}

fn count_key(v: &Value, key: &str) -> usize {
    match v {
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| usize::from(k == key) + count_key(v, key))
            .sum(),
        Value::Array(a) => a.iter().map(|v| count_key(v, key)).sum(),
        _ => 0,
    }
}

/// Collect and validate `x-mcp-header` annotations (Streamable HTTP). Valid
/// annotations sit on primitive properties reachable through `properties`
/// only, with unique token names; anything else invalidates the tool.
pub fn header_params(schema: &Value) -> Result<Vec<(Vec<String>, String)>, String> {
    fn walk(
        schema: &Value,
        path: &mut Vec<String>,
        out: &mut Vec<(Vec<String>, String)>,
    ) -> Result<(), String> {
        let Some(props) = schema.get("properties").and_then(Value::as_object) else {
            return Ok(());
        };
        for (k, p) in props {
            path.push(k.clone());
            if let Some(h) = p.get("x-mcp-header") {
                let name = h.as_str().ok_or("x-mcp-header must be a string")?;
                let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
                if name.is_empty() || !name.bytes().all(token) {
                    return Err(format!("invalid x-mcp-header name {name:?}"));
                }
                match p.get("type").and_then(Value::as_str) {
                    Some("string" | "integer" | "boolean") => {}
                    _ => {
                        return Err(format!(
                            "x-mcp-header {name:?} is not on a string, integer or boolean property"
                        ));
                    }
                }
                out.push((path.clone(), name.to_string()));
            }
            walk(p, path, out)?;
            path.pop();
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(schema, &mut Vec::new(), &mut out)?;
    if out.len() != count_key(schema, "x-mcp-header") {
        return Err("x-mcp-header used outside plain nested properties".into());
    }
    let mut seen = HashSet::new();
    for (_, h) in &out {
        if !seen.insert(h.to_ascii_lowercase()) {
            return Err(format!("duplicate x-mcp-header {h:?}"));
        }
    }
    Ok(out)
}

fn header_args(
    params: &[(Vec<String>, String)],
    args: &Map<String, Value>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (path, name) in params {
        let mut v: Option<&Value> = None;
        let mut obj = Some(args);
        for k in path {
            v = obj.and_then(|o| o.get(k));
            obj = v.and_then(Value::as_object);
        }
        let s = match v {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Bool(b)) => b.to_string(),
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.to_string(),
            _ => continue,
        };
        out.push((format!("Mcp-Param-{name}"), header_value(&s)));
    }
    out
}

/// Map a server's tool list to registrable tools. Returns the tools and the
/// (name, reason) pairs of tools that were skipped.
pub fn map_tools(
    cfg: &McpServerConfig,
    tools: &[Value],
) -> (Vec<RemoteTool>, Vec<(String, String)>) {
    let http = matches!(cfg.transport, TransportConfig::Http { .. });
    let mut out: Vec<RemoteTool> = Vec::new();
    let mut skipped = Vec::new();
    let mut taken = HashSet::new();
    for t in tools {
        let Some(name) = t
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
        else {
            skipped.push(("?".into(), "tool without a name".into()));
            continue;
        };
        if cfg
            .tools
            .as_ref()
            .is_some_and(|allow| !allow.iter().any(|a| a == name))
            || cfg.exclude_tools.iter().any(|x| x == name)
        {
            continue;
        }
        if !taken.insert(name.to_string()) {
            skipped.push((name.into(), "duplicate name".into()));
            continue;
        }
        let parameters = parameters_of(t);
        let header_params = if http {
            match header_params(&parameters) {
                Ok(h) => h,
                Err(e) => {
                    skipped.push((name.into(), e));
                    continue;
                }
            }
        } else {
            Vec::new()
        };
        let desc = t
            .get("description")
            .and_then(Value::as_str)
            .or_else(|| t.get("title").and_then(Value::as_str))
            .unwrap_or("");
        let description = format!(
            "[{}] {}",
            cfg.name,
            text::clip(desc.trim(), MAX_DESCRIPTION_CHARS)
        );
        let mut local = local_tool_name(&cfg.name, name);
        if out.iter().any(|o| o.local_name == local) {
            local = local_tool_name(&cfg.name, &format!("{name}\u{0}"));
        }
        out.push(RemoteTool {
            remote_name: name.into(),
            local_name: local,
            description,
            parameters,
            header_params,
        });
    }
    (out, skipped)
}

/// Render a `tools/call` result as text for the model.
pub fn render_result(result: &Value) -> (String, bool) {
    if result.get("resultType").and_then(Value::as_str) == Some("input_required") {
        return (
            "error: the server asked for user input (elicitation/sampling), which Whim does not support".into(),
            true,
        );
    }
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut parts: Vec<String> = Vec::new();
    for item in result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let s = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or("");
        let size = |k: &str| {
            item.get(k)
                .and_then(Value::as_str)
                .map_or(0, |d| d.len() / 4 * 3)
        };
        match s("type") {
            "text" => parts.push(s("text").to_string()),
            t @ ("image" | "audio") => parts.push(format!(
                "[{t} content: {}, ~{} bytes, not shown]",
                s("mimeType"),
                size("data")
            )),
            "resource_link" => {
                let mut line = format!("[resource link] {}", s("uri"));
                if !s("name").is_empty() {
                    line.push_str(&format!(" ({})", s("name")));
                }
                if !s("description").is_empty() {
                    line.push_str(&format!(": {}", s("description")));
                }
                parts.push(line);
            }
            "resource" => {
                let r = item.get("resource").cloned().unwrap_or_default();
                let rs = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                if let Some(t) = r.get("text").and_then(Value::as_str) {
                    parts.push(format!("[resource {}]\n{t}", rs("uri")));
                } else {
                    parts.push(format!(
                        "[resource {}: {}, binary, not shown]",
                        rs("uri"),
                        rs("mimeType")
                    ));
                }
            }
            other => parts.push(format!("[{other} content not shown]")),
        }
    }
    if parts.is_empty()
        && let Some(sc) = result.get("structuredContent")
    {
        parts.push(serde_json::to_string_pretty(sc).unwrap_or_default());
    }
    let mut out = parts.join("\n");
    if out.trim().is_empty() {
        out = "(no output)".into();
    }
    if out.len() > MAX_RESULT_BYTES {
        let total = out.len();
        let mut cut = MAX_RESULT_BYTES;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str(&format!(
            "\n[whim] result truncated: {total} bytes, kept {cut}"
        ));
    }
    (out, is_error)
}

/// One registered MCP tool.
struct McpTool {
    server: Arc<Server>,
    remote_name: String,
    header_params: Vec<(Vec<String>, String)>,
}

impl ExternalTool for McpTool {
    fn call(&self, env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
        let headers = header_args(&self.header_params, args);
        let name = &self.server.cfg.name;
        match self
            .server
            .call(&self.remote_name, args, &headers, env.cancel)
        {
            Ok(result) => {
                let (text, is_error) = render_result(&result);
                if is_error {
                    ToolOutput::err(ErrorClass::ToolError, text)
                } else {
                    // The effects are unknown, so treat a success as a possible change.
                    let mut out = ToolOutput::ok(text);
                    out.mutated = true;
                    out
                }
            }
            Err(McpError::Cancelled) => ToolOutput::err(
                ErrorClass::Interrupted,
                format!("error: interrupted; MCP server '{name}' was asked to cancel the call"),
            ),
            Err(McpError::Timeout) => ToolOutput::err(
                ErrorClass::ServerError,
                format!(
                    "error: MCP server '{name}' did not answer within {}s (the call was cancelled; its effects are unknown)",
                    self.server.cfg.call_timeout.as_secs()
                ),
            ),
            Err(e) => ToolOutput::err(
                ErrorClass::ServerError,
                format!("error: MCP server '{name}': {e}"),
            ),
        }
    }

    fn may_change_workspace(&self) -> bool {
        self.server.cfg.is_local()
    }
}

/// The outcome of starting one server.
pub struct Connected {
    pub server: Arc<Server>,
    pub protocol: String,
    pub server_name: String,
    pub server_version: String,
    pub instructions: Option<String>,
    pub tools: Vec<RemoteTool>,
    pub skipped: Vec<(String, String)>,
}

impl Connected {
    pub fn specs(&self) -> Vec<ExternalSpec> {
        self.tools
            .iter()
            .map(|t| ExternalSpec {
                name: t.local_name.clone(),
                description: t.description.clone(),
                parameters: t.parameters.clone(),
                capability: Capability::Mcp,
                core: self.server.cfg.eager,
                tool: Arc::new(McpTool {
                    server: self.server.clone(),
                    remote_name: t.remote_name.clone(),
                    header_params: t.header_params.clone(),
                }),
            })
            .collect()
    }
}

pub struct StartReport {
    pub name: String,
    pub elapsed: Duration,
    pub result: Result<Connected, String>,
}

/// Only user-configured names are advertised before discovery. The server
/// must still return a valid tool in tools/list before it can be called.
pub(crate) struct DeferredServer {
    pub cfg: McpServerConfig,
    pub names: Vec<String>,
}

impl DeferredServer {
    pub fn new(cfg: McpServerConfig) -> Self {
        let mut names = Vec::new();
        for remote in cfg.tools.iter().flatten() {
            if !remote.is_empty() && !cfg.exclude_tools.contains(remote) {
                let name = local_tool_name(&cfg.name, remote);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        Self { cfg, names }
    }

    pub fn requested(&self, tool: &str, args: &Value) -> bool {
        if tool != crate::tools::LOAD_TOOLS {
            return args.is_object() && self.names.iter().any(|n| n == tool);
        }
        args.get("names")
            .and_then(Value::as_array)
            .is_some_and(|requested| {
                requested
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|n| self.names.iter().any(|name| name == n))
            })
    }
}

fn start_one(
    cfg: McpServerConfig,
    workspace: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<Connected, String> {
    if transport::is_cancelled(cancel) {
        return Err("interrupted".into());
    }
    let deadline = Instant::now() + cfg.startup_timeout;
    let server = Arc::new(Server::new(cfg, workspace));
    let client = server.client(cancel).map_err(|e| e.to_string())?;
    let tools = if client.has_tools() {
        client
            .list_tools_cancellable(deadline, cancel)
            .map_err(|e| format!("tools/list: {e}"))?
    } else {
        Vec::new()
    };
    let (tools, skipped) = map_tools(&server.cfg, &tools);
    Ok(Connected {
        protocol: client.protocol(),
        server_name: client.server_name.clone(),
        server_version: client.server_version.clone(),
        instructions: client.instructions.clone(),
        tools,
        skipped,
        server,
    })
}

/// Start every configured server in parallel and list their tools. Startup
/// costs the slowest server's time, bounded by its `startup_timeout_secs`.
pub fn start_all(servers: &[McpServerConfig], workspace: &Path) -> Vec<StartReport> {
    start_cancellable(servers.to_vec(), workspace, None)
}

pub(crate) fn start_cancellable(
    servers: Vec<McpServerConfig>,
    workspace: &Path,
    cancel: Option<&AtomicBool>,
) -> Vec<StartReport> {
    std::thread::scope(|scope| {
        let handles: Vec<_> = servers
            .into_iter()
            .map(|cfg| {
                let name = cfg.name.clone();
                let handle = scope.spawn(move || {
                    let t0 = Instant::now();
                    let result = start_one(cfg, workspace, cancel);
                    (t0.elapsed(), result)
                });
                (name, handle)
            })
            .collect();
        handles
            .into_iter()
            .map(|(name, h)| {
                let (elapsed, result) = h.join().unwrap_or_else(|_| {
                    (Duration::ZERO, Err("internal error while starting".into()))
                });
                StartReport {
                    name,
                    elapsed,
                    result,
                }
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(http: bool) -> McpServerConfig {
        McpServerConfig {
            name: "gh".into(),
            transport: if http {
                TransportConfig::Http {
                    url: "https://example.com/mcp".into(),
                    headers: vec![],
                    bearer: None,
                    bearer_env: None,
                }
            } else {
                TransportConfig::Stdio {
                    command: "x".into(),
                    args: vec![],
                    env: vec![],
                    cwd: None,
                }
            },
            permission: None,
            eager: false,
            defer: false,
            tools: None,
            exclude_tools: vec![],
            startup_timeout: Duration::from_secs(1),
            call_timeout: Duration::from_secs(1),
        }
    }

    #[test]
    fn local_names_are_valid_and_distinct() {
        assert_eq!(local_tool_name("gh", "list_issues"), "mcp__gh__list_issues");
        let dotted = local_tool_name("gh", "admin.tools.list");
        assert!(dotted.starts_with("mcp__gh__admin_tools_list_"), "{dotted}");
        assert_ne!(dotted, local_tool_name("gh", "admin_tools.list"));
        let long = local_tool_name("server", &"x".repeat(200));
        assert!(long.len() <= 64, "{long}");
        for n in [dotted, long] {
            assert!(
                n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            );
        }
    }

    #[test]
    fn maps_tools_with_filters_and_schema_cleanup() {
        let tools = vec![
            json!({"name": "a", "description": "A tool", "inputSchema": {"$schema": "x", "properties": {}}}),
            json!({"name": "b"}),
            json!({"name": "a"}),
            json!({"description": "nameless"}),
            json!({"name": "hidden"}),
        ];
        let mut c = cfg(false);
        c.exclude_tools = vec!["hidden".into()];
        let (ok, skipped) = map_tools(&c, &tools);
        let names: Vec<&str> = ok.iter().map(|t| t.local_name.as_str()).collect();
        assert_eq!(names, ["mcp__gh__a", "mcp__gh__b"]);
        assert_eq!(
            ok[0].parameters,
            json!({"type": "object", "properties": {}})
        );
        assert_eq!(ok[0].description, "[gh] A tool");
        assert_eq!(
            ok[1].parameters,
            json!({"type": "object", "properties": {}})
        );
        assert_eq!(skipped.len(), 2);
        // Zero-argument object schema without "properties" gets normalized.
        let zero_arg = vec![json!({"name": "ping", "inputSchema": {"type": "object"}})];
        let (mapped, _) = map_tools(&c, &zero_arg);
        assert_eq!(
            mapped[0].parameters,
            json!({"type": "object", "properties": {}})
        );
        c.tools = Some(vec!["b".into()]);
        assert_eq!(map_tools(&c, &tools).0.len(), 1);
    }

    #[test]
    fn x_mcp_header_validation_and_extraction() {
        let good = json!({"type": "object", "properties": {
            "region": {"type": "string", "x-mcp-header": "Region"},
            "opts": {"type": "object", "properties": {"n": {"type": "integer", "x-mcp-header": "N"}}},
            "q": {"type": "string"}
        }});
        let h = header_params(&good).unwrap();
        assert_eq!(h.len(), 2);
        let args = json!({"region": "eu west", "opts": {"n": 3}, "q": "x"});
        let mut got = header_args(&h, args.as_object().unwrap());
        got.sort();
        assert_eq!(
            got,
            vec![
                ("Mcp-Param-N".to_string(), "3".to_string()),
                ("Mcp-Param-Region".to_string(), "eu west".to_string())
            ]
        );
        for bad in [
            json!({"properties": {"a": {"type": "number", "x-mcp-header": "A"}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "A b"}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "A"}, "b": {"type": "string", "x-mcp-header": "a"}}}),
            json!({"properties": {"a": {"type": "array", "items": {"type": "string", "x-mcp-header": "A"}}}}),
        ] {
            assert!(header_params(&bad).is_err(), "{bad}");
        }
        // Invalid tools are skipped only for HTTP servers.
        let tools = vec![
            json!({"name": "t", "inputSchema": {"properties": {"a": {"type": "number", "x-mcp-header": "A"}}}}),
        ];
        assert_eq!(map_tools(&cfg(true), &tools).0.len(), 0);
        assert_eq!(map_tools(&cfg(false), &tools).0.len(), 1);
    }

    #[test]
    fn renders_results() {
        let (t, e) = render_result(&json!({"content": [
            {"type": "text", "text": "hello"},
            {"type": "image", "data": "AAAA", "mimeType": "image/png"},
            {"type": "resource_link", "uri": "file:///a.rs", "name": "a.rs"},
            {"type": "resource", "resource": {"uri": "file:///b", "text": "body"}},
            {"type": "resource", "resource": {"uri": "file:///c", "blob": "AA==", "mimeType": "x/y"}}
        ]}));
        assert!(!e);
        assert_eq!(
            t,
            "hello\n[image content: image/png, ~3 bytes, not shown]\n[resource link] file:///a.rs (a.rs)\n[resource file:///b]\nbody\n[resource file:///c: x/y, binary, not shown]"
        );
        let (t, e) = render_result(
            &json!({"content": [{"type": "text", "text": "bad date"}], "isError": true}),
        );
        assert!(e);
        assert_eq!(t, "bad date");
        let (t, _) = render_result(&json!({"structuredContent": {"n": 1}}));
        assert!(t.contains("\"n\": 1"));
        assert_eq!(render_result(&json!({})).0, "(no output)");
        assert!(render_result(&json!({"resultType": "input_required"})).1);
        let big = "x".repeat(MAX_RESULT_BYTES + 10);
        let (t, _) = render_result(&json!({"content": [{"type": "text", "text": big}]}));
        assert!(t.ends_with(&format!("kept {MAX_RESULT_BYTES}")));
    }
}
