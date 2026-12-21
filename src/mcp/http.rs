//! Streamable HTTP transport.
//!
//! Every message is its own POST. A reply is either one JSON object or an SSE
//! stream scoped to the request. For `initialize`-era (legacy) servers the
//! transport also carries the `Mcp-Session-Id` the server assigns and ends the
//! session with DELETE on close. Each request runs on a worker thread with its
//! own `ureq::Agent` so cancelling shuts down its socket immediately and
//! unblocks the worker instead of waiting for the read timeout.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::transport::{
    Era, McpError, Pending, Reply, Transport, answer_server_request, notification_message,
    request_message,
};
use crate::provider::{install_crypto_provider, is_loopback_url};
use crate::secret::Secret;

const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ERROR_BODY: u64 = 64 * 1024;

struct State {
    era: Era,
    session: Option<String>,
}

struct InFlight {
    stop: Arc<AtomicBool>,
    agent: ureq::Agent,
}

struct Shared {
    url: String,
    read_timeout: Duration,
    agent: ureq::Agent,
    auth: Vec<(String, Secret)>,
    state: Mutex<State>,
    alive: AtomicBool,
    stops: Mutex<HashMap<u64, InFlight>>,
}

fn build_agent(url: &str, read_timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder()
        // Redirects could carry credentials to another host.
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(read_timeout))
        .user_agent(concat!("whim/", env!("CARGO_PKG_VERSION")));
    if is_loopback_url(url) {
        builder = builder.proxy(None);
    }
    crate::provider::build_interruptible_agent(builder.build())
}

pub struct HttpTransport {
    shared: Arc<Shared>,
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Encode a value for an `Mcp-Name` / `Mcp-Param-*` header: plain when it is
/// visible ASCII without surrounding whitespace, otherwise the Base64 sentinel.
pub fn header_value(v: &str) -> String {
    let plain = !v.is_empty()
        && v.bytes().all(|b| (0x20..=0x7e).contains(&b) || b == b'\t')
        && !v.starts_with([' ', '\t'])
        && !v.ends_with([' ', '\t'])
        && !(v.starts_with("=?base64?") && v.ends_with("?="));
    if plain || v.is_empty() {
        v.to_string()
    } else {
        format!("=?base64?{}?=", base64(v.as_bytes()))
    }
}

/// Reads `data:` payloads of server-sent events.
struct SseReader<R> {
    inner: BufReader<R>,
    line: Vec<u8>,
}

impl<R: Read> SseReader<R> {
    fn new(r: R) -> Self {
        Self {
            inner: BufReader::new(r),
            line: Vec::new(),
        }
    }

    /// The next event's data, or `None` at end of stream.
    fn next_event(&mut self) -> std::io::Result<Option<String>> {
        let mut data: Option<String> = None;
        loop {
            self.line.clear();
            let n = (&mut self.inner)
                .take(MAX_RESPONSE_BYTES)
                .read_until(b'\n', &mut self.line)?;
            if n == 0 {
                return Ok(data);
            }
            let text = String::from_utf8_lossy(&self.line);
            let text = text.trim_end_matches(['\r', '\n']);
            if text.is_empty() {
                if data.is_some() {
                    return Ok(data);
                }
                continue;
            }
            if text.starts_with(':') {
                continue;
            }
            let (field, value) = text.split_once(':').unwrap_or((text, ""));
            if field == "data" {
                let value = value.strip_prefix(' ').unwrap_or(value);
                match &mut data {
                    Some(d) => {
                        d.push('\n');
                        d.push_str(value);
                    }
                    None => data = Some(value.to_string()),
                }
            }
        }
    }
}

impl HttpTransport {
    pub fn new(
        url: &str,
        headers: &[(String, Secret)],
        bearer: Option<&Secret>,
        read_timeout: Duration,
    ) -> Self {
        install_crypto_provider();
        let agent = build_agent(url, read_timeout);
        let mut auth: Vec<(String, Secret)> = headers.to_vec();
        if let Some(b) = bearer {
            auth.push((
                "Authorization".into(),
                Secret::new(format!("Bearer {}", b.expose())),
            ));
        }
        Self {
            shared: Arc::new(Shared {
                url: url.to_string(),
                read_timeout,
                agent,
                auth,
                state: Mutex::new(State {
                    era: Era::Legacy(None),
                    session: None,
                }),
                alive: AtomicBool::new(true),
                stops: Mutex::new(HashMap::new()),
            }),
        }
    }
}

impl Shared {
    fn headers(
        &self,
        method: &str,
        params: &Value,
        extra: &[(String, String)],
    ) -> Vec<(String, String)> {
        let mut h = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
        ];
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match &st.era {
            Era::Modern(v) => {
                h.push(("MCP-Protocol-Version".into(), v.clone()));
                h.push(("Mcp-Method".into(), method.into()));
                let name = match method {
                    "tools/call" | "prompts/get" => params.get("name"),
                    "resources/read" => params.get("uri"),
                    _ => None,
                };
                if let Some(n) = name.and_then(Value::as_str) {
                    h.push(("Mcp-Name".into(), header_value(n)));
                }
                h.extend(extra.iter().cloned());
            }
            Era::Legacy(v) => {
                if let Some(v) = v {
                    h.push(("MCP-Protocol-Version".into(), v.clone()));
                }
                if let Some(s) = &st.session {
                    h.push(("Mcp-Session-Id".into(), s.clone()));
                }
            }
        }
        h
    }

    fn post(
        &self,
        body: &Value,
        headers: &[(String, String)],
    ) -> Result<ureq::http::Response<ureq::Body>, McpError> {
        self.post_with(&self.agent, body, headers)
    }

    fn post_with(
        &self,
        agent: &ureq::Agent,
        body: &Value,
        headers: &[(String, String)],
    ) -> Result<ureq::http::Response<ureq::Body>, McpError> {
        let mut req = agent.post(&self.url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        for (k, v) in &self.auth {
            req = req.header(k, v.expose());
        }
        let bytes = serde_json::to_vec(body).map_err(|e| McpError::Protocol(e.to_string()))?;
        let resp = req
            .send(&bytes[..])
            .map_err(|e| McpError::Closed(format!("{}: {e}", self.url)))?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            return Err(McpError::Http {
                status,
                detail: "redirects are not followed; configure the final URL".into(),
            });
        }
        let legacy = matches!(
            self.state.lock().unwrap_or_else(|e| e.into_inner()).era,
            Era::Legacy(_)
        );
        if legacy
            && let Some(sid) = resp
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty() && s.bytes().all(|b| (0x21..=0x7e).contains(&b)))
        {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).session = Some(sid.to_string());
        }
        Ok(resp)
    }

    /// Perform one request and return its reply.
    fn exchange(
        &self,
        agent: &ureq::Agent,
        id: u64,
        msg: &Value,
        headers: &[(String, String)],
        stop: &AtomicBool,
    ) -> Result<Reply, McpError> {
        if stop.load(Ordering::SeqCst) {
            return Err(McpError::Cancelled);
        }
        let resp = self.post_with(agent, msg, headers).map_err(|e| {
            if stop.load(Ordering::SeqCst) {
                McpError::Cancelled
            } else {
                e
            }
        })?;
        let status = resp.status().as_u16();
        let ctype = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let ok = (200..300).contains(&status);
        let limit = if ok {
            MAX_RESPONSE_BYTES
        } else {
            MAX_ERROR_BODY
        };
        let mut reader = resp.into_body().into_with_config().limit(limit).reader();
        if ok && ctype.starts_with("text/event-stream") {
            let mut sse = SseReader::new(reader);
            while let Some(data) = sse.next_event().map_err(|e| {
                if stop.load(Ordering::SeqCst) {
                    McpError::Cancelled
                } else {
                    McpError::Closed(format!("reading event stream: {e}"))
                }
            })? {
                if stop.load(Ordering::SeqCst) {
                    return Err(McpError::Cancelled);
                }
                let Ok(v) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                if let Some((rid, reply)) = Reply::from_message(&v) {
                    if rid.as_u64() == Some(id) {
                        return Ok(reply);
                    }
                } else if v.get("id").is_some()
                    && let Some(answer) = answer_server_request(&v)
                {
                    // Legacy servers may ask us something mid-stream.
                    let h = self.headers("", &Value::Null, &[]);
                    let _ = self.post(&answer, &h);
                }
            }
            if stop.load(Ordering::SeqCst) {
                return Err(McpError::Cancelled);
            }
            return Err(McpError::Closed(
                "event stream ended without a reply".into(),
            ));
        }
        let mut body = Vec::new();
        reader.read_to_end(&mut body).map_err(|e| {
            if stop.load(Ordering::SeqCst) {
                McpError::Cancelled
            } else {
                McpError::Closed(format!("reading reply: {e}"))
            }
        })?;
        if stop.load(Ordering::SeqCst) {
            return Err(McpError::Cancelled);
        }
        // HTTP 404 on Streamable HTTP signals an expired legacy session (even
        // when the body holds a JSON-RPC error object), so surface it as Http
        // rather than Reply::Error for Client::is_http_session_expired.
        if status == 404 {
            return Err(McpError::Http {
                status,
                detail: crate::text::clip(String::from_utf8_lossy(&body).trim(), 300),
            });
        }
        let parsed: Option<Value> = serde_json::from_slice(&body).ok();
        if let Some((_, reply)) = parsed.as_ref().and_then(Reply::from_message) {
            return Ok(reply);
        }
        // An error body without an id still carries a JSON-RPC error object.
        if !ok
            && let Some(e) = parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .filter(|e| e.get("code").is_some())
        {
            return Ok(Reply::Error {
                code: e["code"].as_i64().unwrap_or(0),
                message: e
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
                data: e.get("data").cloned(),
            });
        }
        if ok {
            return Err(McpError::Protocol(format!(
                "expected a JSON-RPC reply (HTTP {status}, content-type {ctype:?})"
            )));
        }
        Err(McpError::Http {
            status,
            detail: crate::text::clip(String::from_utf8_lossy(&body).trim(), 300),
        })
    }
}

impl Transport for HttpTransport {
    fn start(
        &self,
        id: u64,
        method: &str,
        params: Value,
        extra: &[(String, String)],
    ) -> Result<Pending, McpError> {
        let headers = self.shared.headers(method, &params, extra);
        let msg = request_message(id, method, params);
        let (tx, rx): (Sender<Result<Reply, McpError>>, _) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let agent = build_agent(&self.shared.url, self.shared.read_timeout);
        self.shared
            .stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id,
                InFlight {
                    stop: stop.clone(),
                    agent: agent.clone(),
                },
            );
        let shared = self.shared.clone();
        thread::Builder::new()
            .name("whim-mcp-http".into())
            .spawn(move || {
                let r = shared.exchange(&agent, id, &msg, &headers, &stop);
                shared
                    .stops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                let _ = tx.send(r);
            })
            .map_err(|e| {
                self.shared
                    .stops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                McpError::Closed(format!("cannot start request thread: {e}"))
            })?;
        Ok(Pending { id, rx })
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), McpError> {
        let headers = self.shared.headers(method, &params, &[]);
        let resp = self
            .shared
            .post(&notification_message(method, params), &headers)?;
        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(McpError::Http {
                status,
                detail: String::new(),
            })
        }
    }

    fn cancel(&self, id: u64, reason: &str) {
        if let Some(inflight) = self
            .shared
            .stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
        {
            inflight.stop.store(true, Ordering::SeqCst);
            inflight.agent.shutdown();
        }
        let legacy = matches!(
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .era,
            Era::Legacy(Some(_))
        );
        if legacy {
            // Modern servers treat the closed stream as the cancellation.
            let shared = self.shared.clone();
            let params = json!({"requestId": id, "reason": reason});
            let _ = thread::Builder::new().spawn(move || {
                let h = shared.headers("notifications/cancelled", &params, &[]);
                let _ = shared.post(&notification_message("notifications/cancelled", params), &h);
            });
        }
    }

    fn set_era(&self, era: &Era) {
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(era, Era::Modern(_)) {
            st.session = None;
        }
        st.era = era.clone();
    }

    fn alive(&self) -> bool {
        self.shared.alive.load(Ordering::SeqCst)
    }

    fn diagnostics(&self) -> String {
        String::new()
    }

    fn close(&self) {
        if !self.shared.alive.swap(false, Ordering::SeqCst) {
            return;
        }
        let inflight: Vec<InFlight> = self
            .shared
            .stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, v)| v)
            .collect();
        for item in inflight {
            item.stop.store(true, Ordering::SeqCst);
            item.agent.shutdown();
        }
        let (session, protocol_version) = {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            let version = match &st.era {
                Era::Legacy(v) => v.clone(),
                Era::Modern(_) => None,
            };
            (st.session.take(), version)
        };
        if let Some(sid) = session {
            // End the legacy session (best effort, bounded).
            let shared = self.shared.clone();
            let (tx, rx) = channel();
            let _ = thread::Builder::new().spawn(move || {
                let mut req = shared
                    .agent
                    .delete(&shared.url)
                    .header("Mcp-Session-Id", &sid);
                if let Some(version) = &protocol_version {
                    req = req.header("MCP-Protocol-Version", version);
                }
                for (k, v) in &shared.auth {
                    req = req.header(k, v.expose());
                }
                let _ = req.call();
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    }
}

impl Drop for HttpTransport {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        for (i, o) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn header_values_follow_the_spec_examples() {
        assert_eq!(header_value("us-west1"), "us-west1");
        assert_eq!(
            header_value("Hello, 世界"),
            "=?base64?SGVsbG8sIOS4lueVjA==?="
        );
        assert_eq!(header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
        assert_eq!(header_value("line1\nline2"), "=?base64?bGluZTEKbGluZTI=?=");
        assert_eq!(
            header_value("=?base64?literal?="),
            "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="
        );
    }

    #[test]
    fn sse_reader_joins_data_lines_and_skips_comments() {
        let raw = b": keepalive\r\nevent: message\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata: second\n\ndata: tail";
        let mut r = SseReader::new(&raw[..]);
        assert_eq!(r.next_event().unwrap().as_deref(), Some("{\"a\":\n1}"));
        assert_eq!(r.next_event().unwrap().as_deref(), Some("second"));
        assert_eq!(r.next_event().unwrap().as_deref(), Some("tail"));
        assert_eq!(r.next_event().unwrap(), None);
    }
}
