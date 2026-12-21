//! Model providers: an OpenAI-compatible HTTP client (streaming and not) and a
//! deterministic scripted provider for tests.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::message::{Message, ToolCall};
use crate::repetition::{Loop, RepetitionDetector, find_loop};
use crate::secret::Secret;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Prompt tokens served from the server's prefix cache (llama.cpp `timings.cache_n`
    /// or OpenAI `prompt_tokens_details.cached_tokens`).
    pub cache_n: u64,
    /// Prompt tokens actually evaluated (llama.cpp `timings.prompt_n`).
    pub prompt_n: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelResponse {
    pub content: String,
    /// Separate reasoning text (`reasoning_content` from llama.cpp/DeepSeek-style
    /// servers, `reasoning` from vLLM/Ollama/OpenRouter). Not sent back to the model.
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub finish_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    Http { status: u16, detail: String },
    Connection(String),
    Malformed(String),
    Interrupted,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProviderError::Http { status, detail } => write!(f, "HTTP {status}: {detail}"),
            ProviderError::Connection(m) => write!(f, "connection failed: {m}"),
            ProviderError::Malformed(m) => write!(f, "malformed response: {m}"),
            ProviderError::Interrupted => write!(f, "interrupted"),
        }
    }
}

impl std::error::Error for ProviderError {}

/// How much a response has generated so far, without its content. Lets a
/// front end show that the model is still working (thinking, or writing a
/// tool call) without ever displaying raw reasoning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub reasoning_bytes: usize,
    pub tool_bytes: usize,
}

/// What a provider reports while a request is in flight.
#[derive(Debug, Clone, Copy)]
pub enum StreamEvent<'a> {
    /// Answer text to show as it arrives.
    Text(&'a str),
    /// Generation counters; also sent periodically while waiting, as a heartbeat.
    Progress(Progress),
}

/// Receives stream events (streaming providers send text; all may send progress).
pub type TextSink<'a> = &'a mut dyn FnMut(StreamEvent<'_>);

/// Minimum interval between progress events sent to the sink.
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

pub trait Provider: Send {
    fn complete(
        &mut self,
        messages: &[Message],
        tools: &[Value],
        on_text: TextSink<'_>,
        cancel: Option<&AtomicBool>,
    ) -> Result<ModelResponse, ProviderError>;
}

// ---------- robust response parsing ----------

fn as_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn parse_usage(body: &Value) -> Usage {
    let usage = body.get("usage").filter(|u| u.is_object());
    let timings = body.get("timings").filter(|t| t.is_object());
    let cached = usage
        .and_then(|u| u.get("prompt_tokens_details"))
        .and_then(|d| d.get("cached_tokens"));
    Usage {
        prompt_tokens: as_u64(usage.and_then(|u| u.get("prompt_tokens"))),
        completion_tokens: as_u64(usage.and_then(|u| u.get("completion_tokens"))),
        cache_n: match timings.and_then(|t| t.get("cache_n")) {
            Some(v) => as_u64(Some(v)),
            None => as_u64(cached),
        },
        prompt_n: as_u64(timings.and_then(|t| t.get("prompt_n"))),
    }
}

fn content_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        // Some servers return content as an array of parts.
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str).or_else(|| p.as_str()))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// Reasoning text from a message or delta, under either common field name.
fn reasoning_text(v: &Value) -> String {
    let r = content_text(v.get("reasoning_content"));
    if r.is_empty() {
        content_text(v.get("reasoning"))
    } else {
        r
    }
}

fn arguments_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        // Non-standard servers sometimes return an object; keep it as JSON text.
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Assign unique, non-empty call IDs (servers may omit or repeat them).
fn unique_ids(calls: &mut [ToolCall]) {
    let mut seen = std::collections::HashSet::new();
    for (i, c) in calls.iter_mut().enumerate() {
        if c.id.is_empty() || !seen.insert(c.id.clone()) {
            let mut n = i;
            loop {
                let candidate = format!("call_{n}");
                if seen.insert(candidate.clone()) {
                    c.id = candidate;
                    break;
                }
                n += 1;
            }
        }
    }
}

/// Extract an HTTP-style provider error from an embedded `"error"` field.
/// Returns `None` when `"error"` is absent or `null`.
fn extract_embedded_error(v: &Value) -> Option<ProviderError> {
    let err = v.get("error").filter(|e| !e.is_null())?;
    let status = err
        .get("code")
        .and_then(|c| {
            c.as_u64()
                .or_else(|| c.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&s| (400..600).contains(&s))
        .unwrap_or(500);
    let detail = err
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| err.to_string());
    Some(ProviderError::Http {
        status,
        detail: crate::text::clip(&detail, 500),
    })
}

/// Parse a non-streaming chat completion body, rejecting structural problems
/// with a clear error instead of panicking or silently returning nothing.
pub fn parse_completion(body: &Value) -> Result<ModelResponse, ProviderError> {
    let obj = body
        .as_object()
        .ok_or_else(|| ProviderError::Malformed("response is not a JSON object".into()))?;
    if let Some(err) = extract_embedded_error(body) {
        return Err(err);
    }
    let choice = obj
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(Value::as_object)
        .ok_or_else(|| ProviderError::Malformed("missing choices[0]".into()))?;
    let empty = Map::new();
    let message = choice
        .get("message")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let content = content_text(message.get("content"));
    let reasoning = choice
        .get("message")
        .map(reasoning_text)
        .unwrap_or_default();
    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        if calls.len() > MAX_TOOL_CALLS {
            return Err(ProviderError::Malformed(format!(
                "more than {MAX_TOOL_CALLS} tool calls in one response"
            )));
        }
        for tc in calls {
            let Some(tc) = tc.as_object() else { continue };
            let func = tc
                .get("function")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            let name = func
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() {
                continue;
            }
            let id = tc
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            tool_calls.push(ToolCall::from_raw(
                id,
                name,
                &arguments_text(func.get("arguments")),
            ));
        }
    }
    unique_ids(&mut tool_calls);
    Ok(ModelResponse {
        content,
        reasoning,
        tool_calls,
        usage: parse_usage(body),
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("stop")
            .to_string(),
    })
}

/// Upper bounds on model-supplied tool-call metadata.
pub const MAX_TOOL_CALLS: usize = 64;
pub const MAX_ID_BYTES: usize = 256;
pub const MAX_NAME_BYTES: usize = 128;

#[derive(Debug, Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

fn has_complete_json_object(s: &str) -> bool {
    let trimmed = s.trim();
    !trimmed.is_empty() && matches!(serde_json::from_str::<Value>(trimmed), Ok(Value::Object(_)))
}

/// Incrementally assembles streamed chat-completion chunks (SSE `data:` payloads).
#[derive(Debug, Default)]
pub struct StreamAssembler {
    content: String,
    reasoning: String,
    calls: Vec<PartialCall>,
    index_slots: BTreeMap<u64, usize>,
    finish_reason: Option<String>,
    usage: Usage,
    pub max_bytes: usize,
    bytes: usize,
    repeat_content: RepetitionDetector,
    repeat_reasoning: RepetitionDetector,
    repeat_args: RepetitionDetector,
}

impl StreamAssembler {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            ..Default::default()
        }
    }

    pub fn has_finish_reason(&self) -> bool {
        self.finish_reason.is_some()
    }

    fn allocate_slot(&mut self) -> Result<usize, ProviderError> {
        if self.calls.len() >= MAX_TOOL_CALLS {
            return Err(ProviderError::Malformed(format!(
                "more than {MAX_TOOL_CALLS} tool calls in one response"
            )));
        }
        let slot = self.calls.len();
        self.calls.push(PartialCall::default());
        Ok(slot)
    }

    fn should_start_new_slot(
        slot: &PartialCall,
        chunk_id: Option<&str>,
        chunk_name: Option<&str>,
        chunk_args: &str,
    ) -> bool {
        if chunk_id.is_some_and(|id| !slot.id.is_empty() && slot.id != id) {
            return true;
        }
        if has_complete_json_object(&slot.arguments) {
            let same_id_noop = chunk_id.is_some_and(|id| id == slot.id)
                && chunk_args.is_empty()
                && chunk_name.is_none_or(|n| n == slot.name);
            if !same_id_noop
                && (chunk_id.is_some() || chunk_name.is_some() || !chunk_args.is_empty())
            {
                return true;
            }
        }
        false
    }

    /// Feed one parsed chunk; returns the text delta (if any) for display.
    pub fn feed(&mut self, chunk: &Value) -> Result<Option<String>, ProviderError> {
        if let Some(err) = extract_embedded_error(chunk) {
            return Err(err);
        }
        let u = parse_usage(chunk);
        if u != Usage::default() {
            // Usage arrives in the final chunk; keep the most complete values.
            self.usage.prompt_tokens = self.usage.prompt_tokens.max(u.prompt_tokens);
            self.usage.completion_tokens = self.usage.completion_tokens.max(u.completion_tokens);
            self.usage.cache_n = self.usage.cache_n.max(u.cache_n);
            self.usage.prompt_n = self.usage.prompt_n.max(u.prompt_n);
        }
        let Some(choice) = chunk
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
        else {
            return Ok(None);
        };
        if let Some(fr) = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.finish_reason = Some(fr.to_string());
        }
        let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) else {
            return Ok(None);
        };
        let text = content_text(delta.get("content"));
        self.bytes += text.len();
        let reasoning = reasoning_text(delta);
        self.bytes += reasoning.len();
        self.repeat_reasoning.push(&reasoning);
        self.reasoning.push_str(&reasoning);
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for tc in calls {
                let chunk_idx = tc.get("index").and_then(Value::as_u64);
                let chunk_id = tc
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let func = tc.get("function");
                let chunk_name = func
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let chunk_args = func
                    .map(|f| arguments_text(f.get("arguments")))
                    .unwrap_or_default();

                let slot_idx = match chunk_idx {
                    Some(idx) => match self.index_slots.get(&idx).copied() {
                        Some(existing)
                            if !Self::should_start_new_slot(
                                &self.calls[existing],
                                chunk_id,
                                chunk_name,
                                &chunk_args,
                            ) =>
                        {
                            existing
                        }
                        _ => {
                            let new_slot = self.allocate_slot()?;
                            self.index_slots.insert(idx, new_slot);
                            new_slot
                        }
                    },
                    None => match self.calls.len().checked_sub(1) {
                        Some(last)
                            if !Self::should_start_new_slot(
                                &self.calls[last],
                                chunk_id,
                                chunk_name,
                                &chunk_args,
                            ) =>
                        {
                            last
                        }
                        _ => self.allocate_slot()?,
                    },
                };

                let entry = &mut self.calls[slot_idx];
                if let Some(id) = chunk_id
                    && entry.id.is_empty()
                {
                    if id.len() > MAX_ID_BYTES {
                        return Err(ProviderError::Malformed("tool call id too long".into()));
                    }
                    self.bytes += id.len();
                    entry.id = id.to_string();
                }
                if let Some(name) = chunk_name {
                    // Most servers send the name once; some repeat it in every chunk.
                    if entry.name.is_empty() {
                        entry.name = name.to_string();
                        self.bytes += name.len();
                    } else if entry.name != name {
                        entry.name.push_str(name);
                        self.bytes += name.len();
                    }
                    if entry.name.len() > MAX_NAME_BYTES {
                        return Err(ProviderError::Malformed("tool name too long".into()));
                    }
                }
                if !chunk_args.is_empty() {
                    self.bytes += chunk_args.len();
                    self.repeat_args.push(&chunk_args);
                    entry.arguments.push_str(&chunk_args);
                }
            }
        }
        if self.max_bytes > 0 && self.bytes > self.max_bytes {
            return Err(ProviderError::Malformed(format!(
                "streamed response exceeded {} bytes",
                self.max_bytes
            )));
        }
        if text.is_empty() {
            Ok(None)
        } else {
            self.repeat_content.push(&text);
            self.content.push_str(&text);
            Ok(Some(text))
        }
    }

    /// Bytes of reasoning and tool-call data received so far.
    pub fn progress(&self) -> Progress {
        Progress {
            reasoning_bytes: self.reasoning.len(),
            tool_bytes: self
                .calls
                .iter()
                .map(|c| c.name.len() + c.arguments.len())
                .sum(),
        }
    }

    /// A degenerate loop seen so far in the content, reasoning or tool-call arguments.
    pub fn repetition(&self) -> Option<Loop> {
        self.repeat_content
            .hit()
            .or(self.repeat_reasoning.hit())
            .or(self.repeat_args.hit())
    }

    pub fn finish(self) -> ModelResponse {
        let mut tool_calls: Vec<ToolCall> = self
            .calls
            .into_iter()
            .filter(|c| !c.name.trim().is_empty())
            .map(|c| ToolCall::from_raw(c.id, c.name.trim(), &c.arguments))
            .collect();
        unique_ids(&mut tool_calls);
        ModelResponse {
            content: self.content,
            reasoning: self.reasoning,
            tool_calls,
            usage: self.usage,
            finish_reason: self.finish_reason.unwrap_or_else(|| "stop".into()),
        }
    }
}

// ---------- OpenAI-compatible HTTP provider ----------

#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    pub base_url: String,
    pub model: String,
    /// Sent only to the configured base URL; never logged or persisted.
    pub api_key: Option<Secret>,
    /// Permit sending `api_key` over plain HTTP to a non-loopback host.
    pub allow_insecure_http: bool,
    pub temperature: f64,
    pub max_tokens: u32,
    pub seed: Option<i64>,
    /// llama.cpp prefix-cache hint; only sent to loopback servers.
    pub cache_prompt: bool,
    pub stream: bool,
    pub connect_timeout: Duration,
    /// Maximum idle time waiting for response bytes (prompt evaluation on CPU can be slow).
    pub read_timeout: Duration,
    pub max_response_bytes: u64,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "local".into(),
            api_key: None,
            allow_insecure_http: false,
            temperature: 0.0,
            max_tokens: 1024,
            seed: Some(0),
            cache_prompt: true,
            stream: true,
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(600),
            max_response_bytes: 16 * 1024 * 1024,
        }
    }
}

/// Host part of an http(s) URL, lowercased, without port or brackets.
pub fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(stripped) = hostport.strip_prefix('[') {
        stripped.split(']').next()?
    } else {
        hostport.split(':').next()?
    };
    Some(host.to_ascii_lowercase())
}

/// `scheme://host:port` with the default port made explicit, lowercased.
pub fn url_origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let host = url_host(url)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let after_host = match hostport.rfind(']') {
        Some(i) => &hostport[i + 1..],
        None => hostport.find(':').map_or("", |i| &hostport[i..]),
    };
    let port = match after_host.strip_prefix(':') {
        Some(p) if !p.is_empty() => p.parse::<u16>().ok()?,
        _ => default_port,
    };
    Some(format!("{scheme}://{host}:{port}"))
}

/// Whether a credential may be sent to `url`: HTTPS anywhere, HTTP only to loopback
/// unless explicitly allowed.
pub fn key_allowed_for(url: &str, allow_insecure_http: bool) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://")
        || is_loopback_url(url)
        || (allow_insecure_http && lower.starts_with("http://"))
}

pub fn is_loopback_url(url: &str) -> bool {
    match url_host(url) {
        Some(h) => {
            h == "localhost"
                || h.parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }
        None => false,
    }
}

pub struct OpenAiProvider {
    cfg: OpenAiConfig,
    agent: ureq::Agent,
    #[cfg(test)]
    active_workers: Arc<std::sync::atomic::AtomicUsize>,
}

/// Slice size for blocking transport reads so `Agent::shutdown()` unblocks
/// deterministically on Windows even when `shutdown(SD_BOTH)` does not wake an
/// already-blocked Winsock `recv()` while the peer holds the socket open.
const READ_SLICE: Duration = Duration::from_millis(50);

#[derive(Debug)]
struct ShutdownFlag(AtomicBool);

impl ureq::unversioned::transport::ShutdownHandle for ShutdownFlag {
    fn shutdown(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn aborted_error() -> ureq::Error {
    ureq::Error::Io(std::io::Error::new(
        std::io::ErrorKind::ConnectionAborted,
        "agent shut down",
    ))
}

#[derive(Debug)]
struct InterruptibleTransport<T> {
    inner: T,
    closed: Arc<ShutdownFlag>,
}

impl<T: ureq::unversioned::transport::Transport> ureq::unversioned::transport::Transport
    for InterruptibleTransport<T>
{
    fn buffers(&mut self) -> &mut dyn ureq::unversioned::transport::Buffers {
        self.inner.buffers()
    }

    fn transmit_output(
        &mut self,
        amount: usize,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<(), ureq::Error> {
        if self.closed.0.load(Ordering::SeqCst) {
            return Err(aborted_error());
        }
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(
        &mut self,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<bool, ureq::Error> {
        use ureq::unversioned::transport::NextTimeout;
        use ureq::unversioned::transport::time::Duration as UreqDuration;

        if self.closed.0.load(Ordering::SeqCst) {
            return Err(aborted_error());
        }
        let effective = timeout.for_read();
        if effective.after.is_zero() {
            return Err(ureq::Error::Timeout(effective.reason));
        }
        let started = Instant::now();
        let budget = effective.not_zero().map(|d| *d);
        loop {
            if self.closed.0.load(Ordering::SeqCst) {
                return Err(aborted_error());
            }
            let slice = match budget {
                Some(total) => {
                    let remaining = total.saturating_sub(started.elapsed());
                    if remaining.is_zero() {
                        return Err(ureq::Error::Timeout(effective.reason));
                    }
                    remaining.min(READ_SLICE)
                }
                None => READ_SLICE,
            };
            let slice_timeout = NextTimeout {
                after: UreqDuration::Exact(slice),
                reason: effective.reason,
                per_read: None,
                per_write: timeout.per_write,
            };
            match self.inner.await_input(slice_timeout) {
                Err(ureq::Error::Timeout(_)) => {
                    if self.closed.0.load(Ordering::SeqCst) {
                        return Err(aborted_error());
                    }
                    if let Some(total) = budget
                        && started.elapsed() >= total
                    {
                        return Err(ureq::Error::Timeout(effective.reason));
                    }
                }
                other => {
                    if self.closed.0.load(Ordering::SeqCst) {
                        return Err(aborted_error());
                    }
                    return other;
                }
            }
        }
    }

    fn is_open(&mut self) -> bool {
        !self.closed.0.load(Ordering::SeqCst) && self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

#[derive(Debug, Default)]
struct InterruptibleTcpConnector(ureq::unversioned::transport::TcpConnector);

impl<In: ureq::unversioned::transport::Transport> ureq::unversioned::transport::Connector<In>
    for InterruptibleTcpConnector
{
    type Out = InterruptibleTransport<
        <ureq::unversioned::transport::TcpConnector as ureq::unversioned::transport::Connector<
            In,
        >>::Out,
    >;

    fn connect(
        &self,
        details: &ureq::unversioned::transport::ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(inner) = self.0.connect(details, chained)? else {
            return Ok(None);
        };
        let closed = Arc::new(ShutdownFlag(AtomicBool::new(false)));
        let weak = Arc::downgrade(&closed)
            as std::sync::Weak<dyn ureq::unversioned::transport::ShutdownHandle>;
        (details.register_shutdown)(weak)?;
        Ok(Some(InterruptibleTransport { inner, closed }))
    }
}

/// Build a `ureq::Agent` whose TCP reads slice long timeouts so `Agent::shutdown()`
/// deterministically unblocks active requests on all platforms (including Windows).
pub(crate) fn build_interruptible_agent(config: ureq::config::Config) -> ureq::Agent {
    use ureq::unversioned::resolver::DefaultResolver;
    use ureq::unversioned::transport::{ConnectProxyConnector, Connector, RustlsConnector};

    let connector =
        ().chain(ConnectProxyConnector::default())
            .chain(InterruptibleTcpConnector::default())
            .chain(RustlsConnector::default());
    ureq::Agent::with_parts(config, connector, DefaultResolver::default())
}

fn build_agent(cfg: &OpenAiConfig) -> ureq::Agent {
    let loopback = is_loopback_url(&cfg.base_url);
    let mut builder = ureq::Agent::config_builder()
        // Never follow redirects: they could forward the Authorization header
        // (and the prompt, which contains workspace code) to another host.
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(cfg.connect_timeout))
        .timeout_per_read(Some(cfg.read_timeout))
        .user_agent("whim");
    if loopback {
        // Local inference must not be routed through an environment proxy.
        builder = builder.proxy(None);
    }
    build_interruptible_agent(builder.build())
}

pub(crate) fn install_crypto_provider() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    // ring avoids the aws-lc C/CMake build on every platform; post-quantum key
    // exchange is not needed for talking to a model endpoint today.
    #[allow(deprecated)]
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

impl OpenAiProvider {
    pub fn new(cfg: OpenAiConfig) -> Self {
        install_crypto_provider();
        let agent = build_agent(&cfg);
        Self {
            cfg,
            agent,
            #[cfg(test)]
            active_workers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    pub fn config(&self) -> &OpenAiConfig {
        &self.cfg
    }

    pub fn build_payload(&self, messages: &[Message], tools: &[Value]) -> Value {
        let mut payload = json!({
            "model": self.cfg.model,
            "messages": messages,
            "temperature": self.cfg.temperature,
            "max_tokens": self.cfg.max_tokens,
            "stream": self.cfg.stream,
        });
        if !tools.is_empty() {
            payload["tools"] = Value::Array(tools.to_vec());
            payload["tool_choice"] = json!("auto");
        }
        if let Some(seed) = self.cfg.seed {
            payload["seed"] = json!(seed);
        }
        if self.cfg.stream {
            payload["stream_options"] = json!({"include_usage": true});
        }
        if self.cfg.cache_prompt && is_loopback_url(&self.cfg.base_url) {
            payload["cache_prompt"] = json!(true);
        }
        payload
    }

    fn read_error_detail(reader: &mut impl Read) -> String {
        let mut buf = Vec::new();
        let _ = reader.take(2000).read_to_end(&mut buf);
        crate::text::clip(String::from_utf8_lossy(&buf).trim(), 500)
    }
}

enum WorkerMsg {
    Text(String),
    Progress(Progress),
    Done(Result<ModelResponse, ProviderError>),
}

/// Performs one HTTP exchange on a worker thread, forwarding text deltas.
/// Returns early (with `Interrupted`) once `stop` is set or the receiver is gone.
fn http_exchange(
    agent: &ureq::Agent,
    cfg: &OpenAiConfig,
    body: &[u8],
    tx: &mpsc::SyncSender<WorkerMsg>,
    stop: &AtomicBool,
) -> Result<ModelResponse, ProviderError> {
    let stopped = || stop.load(Ordering::SeqCst);
    if stopped() {
        return Err(ProviderError::Interrupted);
    }
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let mut req = agent.post(&url).header("Content-Type", "application/json");
    if let Some(key) = cfg.api_key.as_ref().filter(|k| !k.expose().is_empty()) {
        if !key_allowed_for(&cfg.base_url, cfg.allow_insecure_http) {
            return Err(ProviderError::Connection(format!(
                "refusing to send an API key over unencrypted HTTP to {}",
                cfg.base_url
            )));
        }
        req = req.header("Authorization", &format!("Bearer {}", key.expose()));
    }
    let resp = req.send(body).map_err(|e| {
        if stopped() {
            ProviderError::Interrupted
        } else {
            ProviderError::Connection(format!("{url}: {e}"))
        }
    })?;
    let status = resp.status().as_u16();
    let mut reader = resp
        .into_body()
        .into_with_config()
        .limit(cfg.max_response_bytes)
        .reader();
    if (300..400).contains(&status) {
        return Err(ProviderError::Http {
            status,
            detail: "redirects are not followed; set --base-url to the final URL".into(),
        });
    }
    if !(200..300).contains(&status) {
        return Err(ProviderError::Http {
            status,
            detail: OpenAiProvider::read_error_detail(&mut reader),
        });
    }

    if !cfg.stream {
        let mut raw = Vec::new();
        reader.read_to_end(&mut raw).map_err(|e| {
            if stopped() {
                ProviderError::Interrupted
            } else {
                ProviderError::Connection(e.to_string())
            }
        })?;
        if stopped() {
            return Err(ProviderError::Interrupted);
        }
        let v: Value = serde_json::from_slice(&raw)
            .map_err(|e| ProviderError::Malformed(format!("invalid JSON: {e}")))?;
        return parse_completion(&v).map(mark_repetition);
    }

    let mut asm = StreamAssembler::new(cfg.max_response_bytes as usize);
    let mut lines = BufReader::new(reader);
    let mut line = Vec::new();
    let mut event_data: Option<String> = None;
    let mut saw_data = false;
    let mut saw_done = false;
    let mut last_progress = Progress::default();

    enum SseAction {
        Continue,
        Done,
        Repetition,
    }

    let dispatch = |raw_data: &str,
                    asm: &mut StreamAssembler,
                    saw_data: &mut bool,
                    saw_done: &mut bool,
                    last_progress: &mut Progress|
     -> Result<SseAction, ProviderError> {
        let data = raw_data.trim();
        if data.is_empty() {
            return Ok(SseAction::Continue);
        }
        *saw_data = true;
        if data == "[DONE]" {
            *saw_done = true;
            return Ok(SseAction::Done);
        }
        let chunk: Value = serde_json::from_str(data)
            .map_err(|e| ProviderError::Malformed(format!("invalid stream chunk: {e}")))?;
        if let Some(delta) = asm.feed(&chunk)?
            && tx.send(WorkerMsg::Text(delta)).is_err()
        {
            return Err(ProviderError::Interrupted);
        }
        let progress = asm.progress();
        if progress != *last_progress {
            *last_progress = progress;
            // Never block the stream on a slow consumer; drop if the queue is full.
            let _ = tx.try_send(WorkerMsg::Progress(progress));
        }
        if asm.repetition().is_some() {
            return Ok(SseAction::Repetition);
        }
        Ok(SseAction::Continue)
    };

    loop {
        if stopped() {
            return Err(ProviderError::Interrupted);
        }
        line.clear();
        let n = (&mut lines)
            .take(1 << 20)
            .read_until(b'\n', &mut line)
            .map_err(|e| {
                if stopped() {
                    ProviderError::Interrupted
                } else {
                    ProviderError::Connection(e.to_string())
                }
            })?;
        if n == 0 {
            if stopped() {
                return Err(ProviderError::Interrupted);
            }
            if let Some(data) = event_data.take() {
                match dispatch(
                    &data,
                    &mut asm,
                    &mut saw_data,
                    &mut saw_done,
                    &mut last_progress,
                )? {
                    SseAction::Continue | SseAction::Done => {}
                    SseAction::Repetition => {
                        let mut r = asm.finish();
                        r.finish_reason = FINISH_REPETITION.into();
                        return Ok(r);
                    }
                }
            }
            break;
        }
        if !line.ends_with(b"\n") && n >= 1 << 20 {
            return Err(ProviderError::Malformed("SSE line exceeds 1 MiB".into()));
        }
        let raw = String::from_utf8_lossy(&line);
        let text = raw.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            if let Some(data) = event_data.take() {
                match dispatch(
                    &data,
                    &mut asm,
                    &mut saw_data,
                    &mut saw_done,
                    &mut last_progress,
                )? {
                    SseAction::Continue => {}
                    SseAction::Done => break,
                    SseAction::Repetition => {
                        // Closing the connection makes llama.cpp-style servers stop generating.
                        let mut r = asm.finish();
                        r.finish_reason = FINISH_REPETITION.into();
                        return Ok(r);
                    }
                }
            }
            continue;
        }
        if text.starts_with(':') {
            continue;
        }
        let Some(rest) = text.strip_prefix("data:") else {
            // A server that ignored stream=true and returned a plain JSON body.
            let trimmed = text.trim();
            if !saw_data && event_data.is_none() && trimmed.starts_with('{') {
                let mut rest = trimmed.to_string();
                lines.read_to_string(&mut rest).map_err(|e| {
                    if stopped() {
                        ProviderError::Interrupted
                    } else {
                        ProviderError::Connection(e.to_string())
                    }
                })?;
                if stopped() {
                    return Err(ProviderError::Interrupted);
                }
                let v: Value = serde_json::from_str(&rest)
                    .map_err(|e| ProviderError::Malformed(format!("invalid JSON: {e}")))?;
                return parse_completion(&v).map(mark_repetition);
            }
            continue; // event:, id:, retry: fields
        };
        let payload = rest.strip_prefix(' ').unwrap_or(rest);
        match &mut event_data {
            Some(buf) => {
                buf.push('\n');
                buf.push_str(payload);
            }
            None => event_data = Some(payload.to_string()),
        }
    }
    if !saw_data {
        return Err(ProviderError::Malformed("empty stream".into()));
    }
    if !saw_done && !asm.has_finish_reason() {
        return Err(ProviderError::Connection(
            "stream ended before completion".into(),
        ));
    }
    Ok(asm.finish())
}

/// `finish_reason` Whim sets when it stopped a response that was looping.
pub const FINISH_REPETITION: &str = "repetition";

/// Flag a complete (non-streamed) response whose content or tool arguments end
/// in a degenerate loop. The tokens are already spent, but the loop output must
/// not be used as an answer or executed.
pub fn mark_repetition(mut r: ModelResponse) -> ModelResponse {
    let looped = find_loop(r.content.as_bytes()).is_some()
        || find_loop(r.reasoning.as_bytes()).is_some()
        || r.tool_calls
            .iter()
            .any(|c| find_loop(c.raw_arguments.as_bytes()).is_some());
    if looped {
        r.finish_reason = FINISH_REPETITION.into();
    }
    r
}

/// Maximum time to wait for a cancelled HTTP worker thread to finish exiting
/// after its socket is shut down. Connected sockets unblock within milliseconds;
/// the bound keeps cancellation responsive even if the worker is blocked in
/// uninterruptible DNS resolution or a TCP SYN connect.
const CANCEL_JOIN_GRACE: Duration = Duration::from_millis(500);

#[cfg(test)]
struct WorkerGuard(Arc<std::sync::atomic::AtomicUsize>);

#[cfg(test)]
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Provider for OpenAiProvider {
    /// The HTTP exchange runs on a worker thread so that cancellation is
    /// observed within ~50 ms even while connecting or while a stream is
    /// stalled. On cancel the underlying `ureq::Agent` is shut down (closing
    /// its active TCP/TLS socket immediately) and replaced with a fresh agent,
    /// then the worker thread is joined within a short grace period.
    fn complete(
        &mut self,
        messages: &[Message],
        tools: &[Value],
        on_text: TextSink<'_>,
        cancel: Option<&AtomicBool>,
    ) -> Result<ModelResponse, ProviderError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(ProviderError::Interrupted);
        }
        let body = serde_json::to_vec(&self.build_payload(messages, tools))
            .map_err(|e| ProviderError::Malformed(e.to_string()))?;
        let (tx, rx) = mpsc::sync_channel::<WorkerMsg>(256);
        let stop = Arc::new(AtomicBool::new(false));
        let (agent, cfg, stop2) = (self.agent.clone(), self.cfg.clone(), stop.clone());
        #[cfg(test)]
        let worker_guard = {
            self.active_workers.fetch_add(1, Ordering::SeqCst);
            WorkerGuard(self.active_workers.clone())
        };
        let worker = std::thread::Builder::new()
            .name("whim-http".into())
            .spawn(move || {
                #[cfg(test)]
                let _guard = worker_guard;
                let r = http_exchange(&agent, &cfg, &body, &tx, &stop2);
                let _ = tx.send(WorkerMsg::Done(r));
            })
            .map_err(|e| ProviderError::Connection(format!("cannot start request thread: {e}")))?;
        let mut progress = Progress::default();
        on_text(StreamEvent::Progress(progress));
        let mut last_emit = Instant::now();
        loop {
            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                stop.store(true, Ordering::SeqCst);
                let old_agent = std::mem::replace(&mut self.agent, build_agent(&self.cfg));
                old_agent.shutdown();
                let deadline = Instant::now() + CANCEL_JOIN_GRACE;
                let mut worker_finished = false;
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    match rx.recv_timeout(remaining) {
                        Ok(WorkerMsg::Done(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            worker_finished = true;
                            break;
                        }
                        Ok(WorkerMsg::Text(_) | WorkerMsg::Progress(_)) => {}
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                    }
                }
                drop(rx);
                if worker_finished {
                    let _ = worker.join();
                }
                return Err(ProviderError::Interrupted);
            }
            if last_emit.elapsed() >= PROGRESS_INTERVAL {
                // Also a heartbeat while the server is still processing the prompt.
                on_text(StreamEvent::Progress(progress));
                last_emit = Instant::now();
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(WorkerMsg::Text(t)) => on_text(StreamEvent::Text(&t)),
                Ok(WorkerMsg::Progress(p)) => progress = p,
                Ok(WorkerMsg::Done(r)) => {
                    let _ = worker.join();
                    return r;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = worker.join();
                    return Err(ProviderError::Connection(
                        "request thread ended unexpectedly".into(),
                    ));
                }
            }
        }
    }
}

// ---------- scripted provider ----------

/// One recorded request: the messages and tool schemas sent.
pub type RecordedRequest = (Vec<Message>, Vec<Value>);

/// Deterministic provider for tests: returns queued responses in order and
/// records every request it receives.
#[derive(Clone, Default)]
pub struct ScriptedProvider {
    responses: Arc<Mutex<VecDeque<Result<ModelResponse, ProviderError>>>>,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl ScriptedProvider {
    pub fn new(responses: Vec<ModelResponse>) -> Self {
        Self::with_results(responses.into_iter().map(Ok).collect())
    }

    pub fn with_results(results: Vec<Result<ModelResponse, ProviderError>>) -> Self {
        Self {
            responses: Arc::new(Mutex::new(results.into())),
            requests: Default::default(),
        }
    }

    pub fn tool_names(&self, request: usize) -> Vec<String> {
        self.requests.lock().unwrap()[request]
            .1
            .iter()
            .filter_map(|s| s["function"]["name"].as_str().map(str::to_string))
            .collect()
    }
}

impl Provider for ScriptedProvider {
    fn complete(
        &mut self,
        messages: &[Message],
        tools: &[Value],
        on_text: TextSink<'_>,
        _cancel: Option<&AtomicBool>,
    ) -> Result<ModelResponse, ProviderError> {
        self.requests
            .lock()
            .unwrap()
            .push((messages.to_vec(), tools.to_vec()));
        let next = self.responses.lock().unwrap().pop_front();
        let resp = next.unwrap_or_else(|| {
            Ok(ModelResponse {
                content: "done".into(),
                finish_reason: "stop".into(),
                ..Default::default()
            })
        })?;
        if !resp.content.is_empty() {
            on_text(StreamEvent::Text(&resp.content));
        }
        Ok(resp)
    }
}

/// Convenience constructor for scripted tool-call responses.
pub fn tool_response(calls: Vec<ToolCall>) -> ModelResponse {
    ModelResponse {
        tool_calls: calls,
        finish_reason: "tool_calls".into(),
        ..Default::default()
    }
}

pub fn text_response(text: &str) -> ModelResponse {
    ModelResponse {
        content: text.into(),
        finish_reason: "stop".into(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_completion_handles_malformed_shapes() {
        for bad in [
            json!([1]),
            json!({}),
            json!({"choices": []}),
            json!({"choices": ["x"]}),
            json!({"error": {"message": "boom"}}),
        ] {
            assert!(parse_completion(&bad).is_err(), "{bad}");
        }
        let odd = json!({
            "choices": [{"message": {"content": [{"type": "text", "text": "hi"}], "tool_calls": [
                "garbage",
                {"function": {"name": "read", "arguments": "{\"path\": "}},
                {"id": "dup", "function": {"name": "read", "arguments": {"path": "a"}}},
                {"id": "dup", "function": {"name": "find", "arguments": null}},
                {"function": {"name": ""}}
            ]}}],
            "usage": {"prompt_tokens": "12", "completion_tokens": -1, "prompt_tokens_details": null},
        });
        let r = parse_completion(&odd).unwrap();
        assert_eq!(r.content, "hi");
        assert_eq!(r.tool_calls.len(), 3);
        assert!(r.tool_calls[0].parse_error.is_some());
        assert_eq!(r.tool_calls[1].arguments, json!({"path": "a"}));
        let ids: std::collections::HashSet<_> = r.tool_calls.iter().map(|c| c.id.clone()).collect();
        assert_eq!(ids.len(), 3, "ids must be unique: {ids:?}");
        assert_eq!(r.usage.prompt_tokens, 12);
        assert_eq!(r.usage.completion_tokens, 0);
    }

    #[test]
    fn error_null_ignored_and_embedded_error_maps_to_http() {
        // Non-streaming: "error": null succeeds.
        let ok = json!({
            "error": null,
            "choices": [{"message": {"content": "fine"}, "finish_reason": "stop"}]
        });
        assert_eq!(parse_completion(&ok).unwrap().content, "fine");

        // Non-streaming: embedded error with 400..600 code maps to ProviderError::Http.
        let rate_limited = json!({"error": {"code": 429, "message": "rate limited"}});
        assert_eq!(
            parse_completion(&rate_limited),
            Err(ProviderError::Http {
                status: 429,
                detail: "rate limited".into(),
            })
        );

        // Non-streaming: non-HTTP or missing code defaults to 500.
        let overflow = json!({"error": {"code": "context_length_exceeded", "message": "too long"}});
        assert_eq!(
            parse_completion(&overflow),
            Err(ProviderError::Http {
                status: 500,
                detail: "too long".into(),
            })
        );

        // Streaming: "error": null succeeds, non-null error maps to ProviderError::Http.
        let mut a = StreamAssembler::new(0);
        assert_eq!(
            a.feed(&json!({"error": null, "choices": [{"delta": {"content": "ok"}}]}))
                .unwrap(),
            Some("ok".into())
        );
        let err = a.feed(&json!({"error": {"code": "503", "message": "upstream overloaded"}}));
        assert_eq!(
            err,
            Err(ProviderError::Http {
                status: 503,
                detail: "upstream overloaded".into(),
            })
        );
    }

    #[test]
    fn stream_assembler_disambiguates_repeated_and_omitted_tool_indexes() {
        // Repeated index: 0 with changing ids (Ollama / proxy pattern).
        let mut a = StreamAssembler::new(0);
        a.feed(&json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "call_1", "function": {"name": "read", "arguments": "{\"path\":\"a.rs\"}"}}
        ]}}]}))
            .unwrap();
        a.feed(&json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "call_2", "function": {"name": "find", "arguments": "{\"glob\":\"*.rs\"}"}}
        ]}}]}))
            .unwrap();
        let r = a.finish();
        assert_eq!(r.tool_calls.len(), 2);
        assert_eq!(r.tool_calls[0].name, "read");
        assert_eq!(r.tool_calls[0].arguments, json!({"path": "a.rs"}));
        assert_eq!(r.tool_calls[1].name, "find");
        assert_eq!(r.tool_calls[1].arguments, json!({"glob": "*.rs"}));

        // Repeated index: 0 without ids, separated by complete JSON arguments (including "{}").
        let mut a = StreamAssembler::new(0);
        a.feed(&json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "function": {"name": "status", "arguments": "{}"}}
        ]}}]}))
        .unwrap();
        a.feed(&json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "function": {"name": "read", "arguments": "{\"pa"}}
        ]}}]}))
        .unwrap();
        a.feed(&json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "function": {"arguments": "th\":\"b.rs\"}"}}
        ]}}]}))
        .unwrap();
        let r = a.finish();
        assert_eq!(r.tool_calls.len(), 2);
        assert_eq!(r.tool_calls[0].name, "status");
        assert_eq!(r.tool_calls[0].arguments, json!({}));
        assert_eq!(r.tool_calls[1].name, "read");
        assert_eq!(r.tool_calls[1].arguments, json!({"path": "b.rs"}));

        // Omitted index across sequential chunks and multiple calls in one chunk.
        let mut a = StreamAssembler::new(0);
        a.feed(&json!({"choices": [{"delta": {"tool_calls": [
            {"id": "c1", "function": {"name": "read", "arguments": "{\"path\":\"x\"}"}},
            {"id": "c2", "function": {"name": "find", "arguments": "{\"glob\":\"*\"}"}}
        ]}}]}))
        .unwrap();
        a.feed(&json!({"choices": [{"delta": {"tool_calls": [
            {"function": {"name": "edit", "arguments": "{\"path\":\"y\"}"}}
        ]}}]}))
        .unwrap();
        let r = a.finish();
        assert_eq!(r.tool_calls.len(), 3);
        assert_eq!(r.tool_calls[0].name, "read");
        assert_eq!(r.tool_calls[1].name, "find");
        assert_eq!(r.tool_calls[2].name, "edit");
    }

    #[test]
    fn empty_finish_reason_does_not_overwrite_earlier_reason() {
        let mut a = StreamAssembler::new(0);
        a.feed(&json!({"choices": [{"delta": {"content": "hi"}, "finish_reason": "tool_calls"}]}))
            .unwrap();
        a.feed(&json!({"choices": [{"delta": {}, "finish_reason": ""}]}))
            .unwrap();
        a.feed(&json!({"choices": [{"delta": {}, "finish_reason": "   "}]}))
            .unwrap();
        assert!(a.has_finish_reason());
        assert_eq!(a.finish().finish_reason, "tool_calls");
    }

    #[test]
    fn stream_assembler_builds_interleaved_tool_calls() {
        let mut a = StreamAssembler::new(0);
        let chunks = [
            json!({"choices": [{"delta": {"content": "Let me "}}]}),
            json!({"choices": [{"delta": {"content": "look."}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c0", "function": {"name": "read", "arguments": "{\"pa"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 1, "id": "c1", "function": {"name": "find", "arguments": ""}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "th\": \"a.rs\"}"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 1, "function": {"arguments": "{\"glob\": \"*.rs\"}"}}]}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            json!({"choices": [], "usage": {"prompt_tokens": 50, "completion_tokens": 9}, "timings": {"cache_n": 40, "prompt_n": 10}}),
        ];
        let mut shown = String::new();
        for c in &chunks {
            if let Some(t) = a.feed(c).unwrap() {
                shown.push_str(&t);
            }
        }
        let r = a.finish();
        assert_eq!(shown, "Let me look.");
        assert_eq!(r.content, "Let me look.");
        assert_eq!(r.finish_reason, "tool_calls");
        assert_eq!(r.tool_calls.len(), 2);
        assert_eq!(r.tool_calls[0].arguments, json!({"path": "a.rs"}));
        assert_eq!(r.tool_calls[1].arguments, json!({"glob": "*.rs"}));
        assert_eq!(
            r.usage,
            Usage {
                prompt_tokens: 50,
                completion_tokens: 9,
                cache_n: 40,
                prompt_n: 10
            }
        );
    }

    #[test]
    fn stream_progress_counts_reasoning_and_tool_bytes_only() {
        let mut a = StreamAssembler::new(0);
        a.feed(&json!({"choices": [{"delta": {"content": "hello"}}]}))
            .unwrap();
        assert_eq!(a.progress(), Progress::default());
        a.feed(&json!({"choices": [{"delta": {"reasoning_content": "abcd"}}]}))
            .unwrap();
        a.feed(&json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c", "function": {"name": "read", "arguments": "{}"}}]}}]})).unwrap();
        assert_eq!(
            a.progress(),
            Progress {
                reasoning_bytes: 4,
                tool_bytes: 6
            }
        );
    }

    #[test]
    fn stream_size_limit() {
        let mut a = StreamAssembler::new(10);
        assert!(
            a.feed(&json!({"choices": [{"delta": {"content": "0123456789abc"}}]}))
                .is_err()
        );
    }

    #[test]
    fn stream_bounds_metadata_and_call_count() {
        let mut a = StreamAssembler::new(1 << 20);
        let many: Vec<Value> = (0..=MAX_TOOL_CALLS)
            .map(|i| json!({"index": i, "id": format!("c{i}"), "function": {"name": "read"}}))
            .collect();
        assert!(
            a.feed(&json!({"choices": [{"delta": {"tool_calls": many}}]}))
                .is_err()
        );
        let mut a = StreamAssembler::new(1 << 20);
        let long_id = "x".repeat(MAX_ID_BYTES + 1);
        assert!(
            a.feed(&json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": long_id}]}}]}))
                .is_err()
        );
        // A name streamed in many differing fragments is bounded.
        let mut a = StreamAssembler::new(1 << 20);
        let mut failed = false;
        for i in 0..1000 {
            let c = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"name": format!("n{i}")}}]}}]});
            if a.feed(&c).is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed, "name growth must be bounded");
        // ids and names count toward the total byte budget.
        let mut a = StreamAssembler::new(100);
        let calls: Vec<Value> = (0..10)
            .map(
                |i| json!({"index": i, "id": format!("id-{i:0>40}"), "function": {"name": "read"}}),
            )
            .collect();
        assert!(
            a.feed(&json!({"choices": [{"delta": {"tool_calls": calls}}]}))
                .is_err()
        );
    }

    #[test]
    fn origins_and_key_policy() {
        assert_eq!(
            url_origin("https://API.openai.com/v1").as_deref(),
            Some("https://api.openai.com:443")
        );
        assert_eq!(
            url_origin("https://api.openai.com:443/v1").as_deref(),
            Some("https://api.openai.com:443")
        );
        assert_eq!(
            url_origin("http://[::1]:8080/v1").as_deref(),
            Some("http://::1:8080")
        );
        assert_ne!(
            url_origin("https://api.openai.com.evil.example/v1"),
            url_origin("https://api.openai.com/v1")
        );
        assert_eq!(url_origin("ftp://x"), None);
        assert!(key_allowed_for("https://example.com/v1", false));
        assert!(key_allowed_for("http://127.0.0.1:8080/v1", false));
        assert!(!key_allowed_for("http://example.com/v1", false));
        assert!(key_allowed_for("http://example.com/v1", true));
        let cfg = OpenAiConfig {
            api_key: Some(Secret::new("sk-dont-print-me-123")),
            ..Default::default()
        };
        assert!(!format!("{cfg:?}").contains("dont-print"));
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_url("http://127.0.0.1:8080/v1"));
        assert!(is_loopback_url("http://localhost:11434/v1"));
        assert!(is_loopback_url("http://[::1]:8080/v1"));
        assert!(!is_loopback_url("https://api.openai.com/v1"));
        assert!(!is_loopback_url("http://127.0.0.1.evil.com/v1"));
        assert!(!is_loopback_url("http://localhost@evil.com/v1"));
    }

    #[test]
    fn cancel_during_stalled_stream_joins_worker_and_closes_socket() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (closed_tx, closed_rx) = mpsc::channel::<Instant>();
        let server = std::thread::spawn(move || {
            // Connection 1: send partial SSE chunk, then wait for client to close.
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).unwrap();
            let partial = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Connection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            );
            stream.write_all(partial.as_bytes()).unwrap();
            let _ = stream.flush();
            let mut buf = [0u8; 64];
            let _ = reader.read(&mut buf);
            let _ = closed_tx.send(Instant::now());

            // Connection 2: verify the provider's replacement agent still works.
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).unwrap();
            let ok = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Connection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            );
            stream.write_all(ok.as_bytes()).unwrap();
            let _ = stream.flush();
        });

        let mut p = OpenAiProvider::new(OpenAiConfig {
            base_url: format!("http://{addr}/v1"),
            stream: true,
            ..Default::default()
        });
        let cancel = AtomicBool::new(false);
        let mut cancel_at: Option<Instant> = None;
        let mut shown = String::new();
        let res = p.complete(
            &[Message::user("hi")],
            &[],
            &mut |ev| {
                if let StreamEvent::Text(t) = ev {
                    shown.push_str(t);
                    if shown == "partial" && cancel_at.is_none() {
                        cancel_at = Some(Instant::now());
                        cancel.store(true, Ordering::SeqCst);
                    }
                }
            },
            Some(&cancel),
        );
        let cancel_at = cancel_at.expect("partial chunk should have triggered cancel");
        assert_eq!(res, Err(ProviderError::Interrupted));
        assert_eq!(
            p.active_workers.load(Ordering::SeqCst),
            0,
            "worker thread must be joined before complete() returns"
        );
        assert!(
            cancel_at.elapsed() < Duration::from_millis(500),
            "cancel took {:?}",
            cancel_at.elapsed()
        );
        let closed_at = closed_rx
            .recv_timeout(Duration::from_millis(500))
            .expect("server must observe connection close promptly");
        assert!(
            closed_at.saturating_duration_since(cancel_at) < Duration::from_millis(500),
            "server observed close after {:?}",
            closed_at.saturating_duration_since(cancel_at)
        );

        let follow_up = p
            .complete(&[Message::user("again")], &[], &mut |_| {}, None)
            .expect("provider must remain usable after cancel");
        assert_eq!(follow_up.content, "recovered");
        assert_eq!(p.active_workers.load(Ordering::SeqCst), 0);
        server.join().unwrap();
    }

    #[derive(Debug)]
    struct SilentTimeoutTransport {
        buffers: ureq::unversioned::transport::LazyBuffers,
    }

    impl ureq::unversioned::transport::Transport for SilentTimeoutTransport {
        fn buffers(&mut self) -> &mut dyn ureq::unversioned::transport::Buffers {
            &mut self.buffers
        }

        fn transmit_output(
            &mut self,
            _amount: usize,
            _timeout: ureq::unversioned::transport::NextTimeout,
        ) -> Result<(), ureq::Error> {
            Ok(())
        }

        fn await_input(
            &mut self,
            timeout: ureq::unversioned::transport::NextTimeout,
        ) -> Result<bool, ureq::Error> {
            let effective = timeout.for_read();
            if let Some(d) = effective.not_zero() {
                std::thread::sleep(*d);
            }
            Err(ureq::Error::Timeout(effective.reason))
        }

        fn is_open(&mut self) -> bool {
            true
        }
    }

    #[test]
    fn interruptible_transport_unblocks_on_shutdown_flag_when_socket_ignores_shutdown() {
        use ureq::unversioned::transport::time::Duration as UreqDuration;
        use ureq::unversioned::transport::{LazyBuffers, NextTimeout, ShutdownHandle, Transport};

        let closed = Arc::new(ShutdownFlag(AtomicBool::new(false)));
        let mut transport = InterruptibleTransport {
            inner: SilentTimeoutTransport {
                buffers: LazyBuffers::new(64, 64),
            },
            closed: closed.clone(),
        };
        let started = Instant::now();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            closed.shutdown();
        });
        let timeout = NextTimeout {
            after: UreqDuration::NotHappening,
            reason: ureq::Timeout::Global,
            per_read: Some(UreqDuration::from_secs(600)),
            per_write: None,
        };
        let err = transport.await_input(timeout).unwrap_err();
        trigger.join().unwrap();
        assert!(
            matches!(&err, ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionAborted),
            "expected ConnectionAborted, got {err:?}"
        );
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "shutdown unblock took {:?}",
            started.elapsed()
        );
        assert!(!transport.is_open());
    }

    #[test]
    fn interruptible_transport_preserves_caller_read_timeout() {
        use ureq::unversioned::transport::time::Duration as UreqDuration;
        use ureq::unversioned::transport::{LazyBuffers, NextTimeout, Transport};

        let closed = Arc::new(ShutdownFlag(AtomicBool::new(false)));
        let mut transport = InterruptibleTransport {
            inner: SilentTimeoutTransport {
                buffers: LazyBuffers::new(64, 64),
            },
            closed,
        };
        let started = Instant::now();
        let timeout = NextTimeout {
            after: UreqDuration::NotHappening,
            reason: ureq::Timeout::Global,
            per_read: Some(UreqDuration::from_millis(120)),
            per_write: None,
        };
        let err = transport.await_input(timeout).unwrap_err();
        assert!(
            matches!(err, ureq::Error::Timeout(ureq::Timeout::PerRead)),
            "expected Timeout(PerRead), got {err:?}"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(100),
            "timed out too early: {:?}",
            started.elapsed()
        );
    }
}
