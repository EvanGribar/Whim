//! Protocol client: version negotiation across MCP eras, tool listing and calls.
//!
//! Whim speaks the stateless 2026-07-28 revision ("modern") and the
//! `initialize`-based revisions before it ("legacy"), following the
//! specification's dual-era rules: probe with `server/discover`; a result or a
//! recognized modern error means modern, anything else (another error, no
//! answer in time, or an HTTP error without a modern error body) means legacy,
//! and the client falls back to the `initialize` handshake.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::transport::{Era, McpError, Pending, Reply, Transport};

pub const MODERN_VERSION: &str = "2026-07-28";
/// Legacy revisions Whim accepts, newest first.
pub const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const UNSUPPORTED_VERSION: i64 = -32022;
const HEADER_MISMATCH: i64 = -32020;
const MISSING_CAPABILITY: i64 = -32021;
/// How long to wait for a `server/discover` answer before also trying
/// `initialize`. A late discover result still wins (see `connect`).
const PROBE_WAIT: Duration = Duration::from_secs(3);
const MAX_LIST_PAGES: usize = 64;
const MAX_TOOLS: usize = 2000;

pub struct Client {
    transport: Box<dyn Transport>,
    era: Era,
    next_id: AtomicU64,
    pub server_name: String,
    pub server_version: String,
    pub instructions: Option<String>,
    has_tools: bool,
}

fn client_info() -> Value {
    json!({"name": "whim", "version": env!("CARGO_PKG_VERSION")})
}

fn rpc(reply: Reply) -> Result<Value, McpError> {
    match reply {
        Reply::Result(v) => Ok(v),
        Reply::Error {
            code,
            message,
            data,
        } => Err(McpError::Rpc {
            code,
            message,
            data,
        }),
    }
}

/// Which outcome of the probe decides what.
enum Probe {
    Modern(Value),
    /// Modern server that rejected our version; carries its supported list.
    ModernVersions(Vec<String>),
    Legacy,
    Fail(McpError),
}

fn classify_probe(r: Result<Reply, McpError>) -> Probe {
    match r {
        Ok(Reply::Result(v)) => Probe::Modern(v),
        Ok(Reply::Error {
            code: UNSUPPORTED_VERSION,
            data,
            ..
        }) => Probe::ModernVersions(
            data.as_ref()
                .and_then(|d| d.get("supported"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        ),
        Ok(Reply::Error {
            code: code @ (HEADER_MISMATCH | MISSING_CAPABILITY),
            message,
            data,
        }) => Probe::Fail(McpError::Rpc {
            code,
            message,
            data,
        }),
        Ok(Reply::Error { .. }) => Probe::Legacy,
        Err(McpError::Http { status, .. }) if (400..500).contains(&status) => Probe::Legacy,
        Err(McpError::Timeout) => Probe::Legacy,
        Err(e) => Probe::Fail(e),
    }
}

impl Client {
    /// Negotiate a protocol version with a freshly opened transport.
    pub fn connect(transport: Box<dyn Transport>, timeout: Duration) -> Result<Client, McpError> {
        Self::connect_cancellable(transport, timeout, None)
    }

    pub(super) fn connect_cancellable(
        transport: Box<dyn Transport>,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Client, McpError> {
        let deadline = Instant::now() + timeout;
        let mut c = Client {
            transport,
            era: Era::Modern(MODERN_VERSION.into()),
            next_id: AtomicU64::new(1),
            server_name: String::new(),
            server_version: String::new(),
            instructions: None,
            has_tools: false,
        };
        match c.negotiate(deadline, cancel) {
            Ok(()) => Ok(c),
            Err(e) => {
                let diag = c.transport.diagnostics();
                c.transport.close();
                Err(match e {
                    McpError::Closed(m) if !diag.is_empty() => McpError::Closed(format!(
                        "{m}; server output: {}",
                        crate::text::clip(&diag, 600)
                    )),
                    McpError::Timeout if !diag.is_empty() => McpError::Closed(format!(
                        "no answer within {}s; server output: {}",
                        timeout.as_secs(),
                        crate::text::clip(&diag, 600)
                    )),
                    e => e,
                })
            }
        }
    }

    fn negotiate(
        &mut self,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), McpError> {
        let c = self;
        c.transport.set_era(&c.era);
        let probe = c.start("server/discover", json!({}), &[])?;
        let first = probe.wait(deadline.min(Instant::now() + PROBE_WAIT), cancel);
        let outcome = match first {
            Err(McpError::Timeout) if Instant::now() < deadline => {
                // A slow-starting modern server may still answer the probe, so
                // send `initialize` too and take whichever answer decides first.
                return c.race_initialize(probe, deadline, cancel);
            }
            r => classify_probe(r),
        };
        match outcome {
            Probe::Modern(v) => {
                let versions: Vec<&str> = v
                    .get("supportedVersions")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if !versions.is_empty() && !versions.contains(&MODERN_VERSION) {
                    if versions.iter().any(|v| LEGACY_VERSIONS.contains(v)) {
                        return c.initialize(deadline, cancel);
                    }
                    return Err(McpError::Protocol(format!(
                        "server supports protocol versions {versions:?}; Whim supports {MODERN_VERSION} and {LEGACY_VERSIONS:?}"
                    )));
                }
                c.read_identity(&v);
                Ok(())
            }
            Probe::ModernVersions(list) => {
                if list.iter().any(|v| LEGACY_VERSIONS.contains(&v.as_str())) {
                    c.initialize(deadline, cancel)
                } else {
                    Err(McpError::Protocol(format!(
                        "server supports protocol versions {list:?}; Whim supports {MODERN_VERSION} and {LEGACY_VERSIONS:?}"
                    )))
                }
            }
            Probe::Legacy => c.initialize(deadline, cancel),
            Probe::Fail(e) => Err(e),
        }
    }

    fn race_initialize(
        &mut self,
        probe: Pending,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), McpError> {
        self.era = Era::Legacy(None);
        self.transport.set_era(&self.era);
        let init = self.start("initialize", self.initialize_params(), &[])?;
        let mut probe = Some(probe);
        loop {
            if super::transport::is_cancelled(cancel) {
                return Err(McpError::Cancelled);
            }
            if let Some(p) = &probe
                && let Some(r) = p.poll()
            {
                match classify_probe(r) {
                    Probe::Modern(v) => {
                        self.transport.cancel(init.id, "using the modern protocol");
                        self.era = Era::Modern(MODERN_VERSION.into());
                        self.transport.set_era(&self.era);
                        self.read_identity(&v);
                        return Ok(());
                    }
                    _ => probe = None, // legacy after all: wait for initialize
                }
            }
            if let Some(r) = init.poll() {
                return self.finish_initialize(r);
            }
            if Instant::now() >= deadline {
                return Err(McpError::Timeout);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn initialize_params(&self) -> Value {
        json!({
            "protocolVersion": LEGACY_VERSIONS[0],
            "capabilities": {},
            "clientInfo": client_info(),
        })
    }

    fn initialize(
        &mut self,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), McpError> {
        self.era = Era::Legacy(None);
        self.transport.set_era(&self.era);
        let p = self.start("initialize", self.initialize_params(), &[])?;
        let r = p.wait(deadline, cancel);
        if r.is_err() {
            self.transport.cancel(p.id, "initialize failed");
        }
        self.finish_initialize(r)
    }

    fn finish_initialize(&mut self, r: Result<Reply, McpError>) -> Result<(), McpError> {
        let v = rpc(r?)?;
        let version = v
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(LEGACY_VERSIONS[0])
            .to_string();
        if !LEGACY_VERSIONS.contains(&version.as_str()) {
            return Err(McpError::Protocol(format!(
                "server chose protocol version {version:?}, which Whim does not support"
            )));
        }
        if let Some(info) = v.get("serverInfo") {
            self.read_info(info);
        }
        self.instructions = v
            .get("instructions")
            .and_then(Value::as_str)
            .map(str::to_string);
        self.has_tools = Self::advertises_tools(&v);
        self.era = Era::Legacy(Some(version));
        self.transport.set_era(&self.era);
        self.transport
            .notify("notifications/initialized", json!({}))
    }

    fn advertises_tools(payload: &Value) -> bool {
        match payload.get("capabilities") {
            Some(caps) => caps
                .get("tools")
                .is_some_and(|t| !t.is_null() && *t != Value::Bool(false)),
            // Minimal `server/discover` responses may omit `capabilities` entirely;
            // only skip `tools/list` when a server explicitly declares capabilities
            // without `tools`.
            None => true,
        }
    }

    fn read_identity(&mut self, discover: &Value) {
        if let Some(info) = discover.pointer("/_meta/io.modelcontextprotocol~1serverInfo") {
            self.read_info(info);
        }
        self.instructions = discover
            .get("instructions")
            .and_then(Value::as_str)
            .map(str::to_string);
        self.has_tools = Self::advertises_tools(discover);
    }

    fn read_info(&mut self, info: &Value) {
        let s = |k: &str| {
            info.get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        self.server_name = s("name");
        self.server_version = s("version");
    }

    pub fn protocol(&self) -> String {
        match &self.era {
            Era::Modern(v) => v.clone(),
            Era::Legacy(v) => v.clone().unwrap_or_default(),
        }
    }

    pub fn has_tools(&self) -> bool {
        self.has_tools
    }

    pub fn alive(&self) -> bool {
        self.transport.alive()
    }

    pub fn diagnostics(&self) -> String {
        self.transport.diagnostics()
    }

    pub fn is_http_session_expired(&self, e: &McpError) -> bool {
        matches!(self.era, Era::Legacy(_)) && matches!(e, McpError::Http { status: 404, .. })
    }

    fn start(
        &self,
        method: &str,
        mut params: Value,
        headers: &[(String, String)],
    ) -> Result<Pending, McpError> {
        if let Era::Modern(v) = &self.era {
            let meta = params
                .as_object_mut()
                .expect("params are an object")
                .entry("_meta")
                .or_insert_with(|| json!({}));
            meta["io.modelcontextprotocol/protocolVersion"] = json!(v);
            meta["io.modelcontextprotocol/clientInfo"] = client_info();
            meta["io.modelcontextprotocol/clientCapabilities"] = json!({});
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.transport.start(id, method, params, headers)
    }

    /// Send a request and wait for its result.
    pub fn request(
        &self,
        method: &str,
        params: Value,
        headers: &[(String, String)],
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, McpError> {
        let p = self.start(method, params, headers)?;
        match p.wait(deadline, cancel) {
            Ok(r) => rpc(r),
            Err(e) => {
                let why = match e {
                    McpError::Cancelled => "cancelled by the user",
                    McpError::Timeout => "timed out",
                    _ => "client gave up",
                };
                self.transport.cancel(p.id, why);
                Err(e)
            }
        }
    }

    /// All tools, following pagination.
    pub fn list_tools(&self, deadline: Instant) -> Result<Vec<Value>, McpError> {
        self.list_tools_cancellable(deadline, None)
    }

    pub(super) fn list_tools_cancellable(
        &self,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Value>, McpError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let mut params = Map::new();
            if let Some(c) = &cursor {
                params.insert("cursor".into(), json!(c));
            }
            let r = self.request("tools/list", Value::Object(params), &[], deadline, cancel)?;
            if let Some(a) = r.get("tools").and_then(Value::as_array) {
                tools.extend(a.iter().cloned());
            }
            if tools.len() > MAX_TOOLS {
                tools.truncate(MAX_TOOLS);
                break;
            }
            match r.get("nextCursor").and_then(Value::as_str) {
                Some(c) if !c.is_empty() && cursor.as_deref() != Some(c) => cursor = Some(c.into()),
                _ => break,
            }
        }
        Ok(tools)
    }

    pub fn close(&self) {
        self.transport.close();
    }
}
