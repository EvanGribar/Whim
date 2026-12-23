//! JSON-RPC plumbing shared by the stdio and HTTP transports.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A JSON-RPC response: a result or an error object.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Result(Value),
    Error {
        code: i64,
        message: String,
        data: Option<Value>,
    },
}

impl Reply {
    /// Interpret a parsed message as a response, if it is one.
    pub fn from_message(v: &Value) -> Option<(Value, Reply)> {
        let id = v.get("id")?.clone();
        if v.get("method").is_some() {
            return None; // a request from the server
        }
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            return Some((
                id,
                Reply::Error {
                    code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    data: e.get("data").cloned(),
                },
            ));
        }
        let r = v.get("result")?;
        Some((id, Reply::Result(r.clone())))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum McpError {
    Timeout,
    Cancelled,
    /// The connection or process is gone.
    Closed(String),
    Http {
        status: u16,
        detail: String,
    },
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    Protocol(String),
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            McpError::Timeout => f.write_str("timed out"),
            McpError::Cancelled => f.write_str("cancelled"),
            McpError::Closed(m) => write!(f, "connection closed: {m}"),
            McpError::Http { status, detail } if detail.is_empty() => write!(f, "HTTP {status}"),
            McpError::Http { status, detail } => write!(f, "HTTP {status}: {detail}"),
            McpError::Rpc { code, message, .. } => write!(f, "server error {code}: {message}"),
            McpError::Protocol(m) => write!(f, "protocol error: {m}"),
        }
    }
}

/// A request that has been sent and whose reply has not been read yet.
pub struct Pending {
    pub id: u64,
    pub rx: Receiver<Result<Reply, McpError>>,
}

pub(crate) fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::SeqCst))
}

impl Pending {
    /// Wait for the reply until `deadline`, checking `cancel` every 50 ms.
    pub fn wait(&self, deadline: Instant, cancel: Option<&AtomicBool>) -> Result<Reply, McpError> {
        loop {
            if is_cancelled(cancel) {
                return Err(McpError::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(McpError::Timeout);
            }
            match self
                .rx
                .recv_timeout((deadline - now).min(Duration::from_millis(50)))
            {
                Ok(r) => return r,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(McpError::Closed("no reply".into()));
                }
            }
        }
    }

    /// Non-blocking check.
    pub fn poll(&self) -> Option<Result<Reply, McpError>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(McpError::Closed("no reply".into()))),
        }
    }
}

/// What the transport must know about the negotiated protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Era {
    /// 2026-07-28 and later: stateless, metadata on every request.
    Modern(String),
    /// `initialize`-based revisions. `None` while the handshake is in progress.
    Legacy(Option<String>),
}

pub trait Transport: Send + Sync {
    /// Send a request with the given id. `headers` are extra HTTP headers
    /// (ignored by stdio).
    fn start(
        &self,
        id: u64,
        method: &str,
        params: Value,
        headers: &[(String, String)],
    ) -> Result<Pending, McpError>;
    fn notify(&self, method: &str, params: Value) -> Result<(), McpError>;
    /// Tell the server a request was abandoned (best effort).
    fn cancel(&self, id: u64, reason: &str);
    fn set_era(&self, era: &Era);
    /// False once the process has exited or the connection is unusable.
    fn alive(&self) -> bool;
    /// Recent server diagnostics (stderr tail), for error messages.
    fn diagnostics(&self) -> String;
    /// Shut the connection down (also done on drop).
    fn close(&self);
}

pub(crate) fn request_message(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

pub(crate) fn notification_message(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

/// The answer to a request the server sent us. Whim offers no client
/// features (roots, sampling, elicitation), so only `ping` succeeds.
pub(crate) fn answer_server_request(msg: &Value) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg.get("method")?.as_str()?;
    Some(if method == "ping" {
        json!({"jsonrpc": "2.0", "id": id, "result": {}})
    } else {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("Whim does not support {method}")}})
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_messages() {
        let (id, r) =
            Reply::from_message(&json!({"jsonrpc": "2.0", "id": 3, "result": {"a": 1}})).unwrap();
        assert_eq!(id, json!(3));
        assert_eq!(r, Reply::Result(json!({"a": 1})));
        let (_, e) =
            Reply::from_message(&json!({"id": "x", "error": {"code": -32601, "message": "nope"}}))
                .unwrap();
        assert!(matches!(e, Reply::Error { code: -32601, .. }));
        // Error takes precedence when a server also includes "result": null.
        let (_, e_with_null_result) = Reply::from_message(
            &json!({"jsonrpc": "2.0", "id": 4, "result": null, "error": {"code": -32601, "message": "method not found"}}),
        )
        .unwrap();
        assert!(matches!(
            e_with_null_result,
            Reply::Error { code: -32601, .. }
        ));
        // "error": null alongside a result still decodes as Result.
        let (_, r_with_null_err) = Reply::from_message(
            &json!({"jsonrpc": "2.0", "id": 5, "result": {"ok": true}, "error": null}),
        )
        .unwrap();
        assert_eq!(r_with_null_err, Reply::Result(json!({"ok": true})));
        assert!(Reply::from_message(&json!({"id": 6, "error": null})).is_none());
        assert!(Reply::from_message(&json!({"id": 1, "method": "ping"})).is_none());
        assert!(Reply::from_message(&json!({"method": "notifications/progress"})).is_none());
        let pong = answer_server_request(&json!({"id": 9, "method": "ping"})).unwrap();
        assert_eq!(pong["result"], json!({}));
        let no = answer_server_request(&json!({"id": 9, "method": "roots/list"})).unwrap();
        assert_eq!(no["error"]["code"], -32601);
    }
}
