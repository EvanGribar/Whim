//! A small stdio MCP server used by Whim's tests (`tests/mcp.rs`).
//!
//! Flags: `--era modern|legacy|dual` (default dual), `--silent-pre-init`
//! (legacy: ignore requests before `initialize` instead of answering with an
//! error), `--delay-start-ms N`, `--noise` (print a non-JSON line on stdout).

use std::io::{BufRead, Write};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Opts {
    modern: bool,
    legacy: bool,
    silent_pre_init: bool,
}

fn send(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn reply(id: &Value, result: Value) {
    send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn error(id: &Value, code: i64, message: &str) {
    send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
}

fn tools() -> Value {
    json!([
        {"name": "echo", "description": "Echo text back.", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}},
        {"name": "add", "description": "Add two integers.", "inputSchema": {"$schema": "https://json-schema.org/draft/2020-12/schema", "type": "object", "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}}}, "outputSchema": {"type": "object"}},
        {"name": "fail", "description": "Always reports a tool error."},
        {"name": "sleep", "description": "Sleep for ms milliseconds.", "inputSchema": {"type": "object", "properties": {"ms": {"type": "integer"}}}},
        {"name": "touch", "description": "Create a file in the working directory.", "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}}},
        {"name": "crash", "description": "Exit immediately."},
        {"name": "env", "description": "Read an environment variable.", "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}}},
        {"name": "admin.list", "description": "A dotted name."}
    ])
}

/// Wait `ms`, returning early (true) if a cancellation for `id` arrives.
fn sleep_cancellable(ms: u64, id: &Value, rx: &Receiver<Value>, backlog: &mut Vec<Value>) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        if let Ok(m) = rx.recv_timeout(Duration::from_millis(10)) {
            if m["method"] == "notifications/cancelled" && m["params"]["requestId"] == *id {
                eprintln!("cancelled {id}");
                return true;
            }
            backlog.push(m);
        }
    }
    false
}

fn call_tool(id: &Value, params: &Value, rx: &Receiver<Value>, backlog: &mut Vec<Value>) {
    let args = &params["arguments"];
    let text = |t: String| json!({"content": [{"type": "text", "text": t}]});
    match params["name"].as_str().unwrap_or("") {
        "echo" => reply(
            id,
            text(format!("echo: {}", args["text"].as_str().unwrap_or(""))),
        ),
        "add" => {
            let n = args["a"].as_i64().unwrap_or(0) + args["b"].as_i64().unwrap_or(0);
            reply(id, json!({"content": [], "structuredContent": {"sum": n}}));
        }
        "fail" => reply(
            id,
            json!({"content": [{"type": "text", "text": "it broke"}], "isError": true}),
        ),
        "sleep" => {
            if !sleep_cancellable(args["ms"].as_u64().unwrap_or(0), id, rx, backlog) {
                reply(id, text("slept".into()));
            }
        }
        "touch" => {
            let p = args["path"].as_str().unwrap_or("touched.txt");
            let _ = std::fs::write(p, "x");
            reply(id, text(format!("created {p}")));
        }
        "crash" => std::process::exit(3),
        "env" => {
            let v = std::env::var(args["name"].as_str().unwrap_or(""))
                .unwrap_or_else(|_| "<unset>".into());
            reply(id, text(v));
        }
        "admin.list" => reply(id, text("listed".into())),
        other => error(id, -32602, &format!("Unknown tool: {other}")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let flag = |f: &str| {
        args.iter()
            .position(|a| a == f)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let era = flag("--era").unwrap_or_else(|| "dual".into());
    let o = Opts {
        modern: era != "legacy",
        legacy: era != "modern",
        silent_pre_init: args.iter().any(|a| a == "--silent-pre-init"),
    };
    if let Some(ms) = flag("--delay-start-ms") {
        std::thread::sleep(Duration::from_millis(ms.parse().unwrap_or(0)));
    }
    if args.iter().any(|a| a == "--noise") {
        println!("fake server starting up (not JSON)");
    }
    eprintln!("fake mcp server ready ({era})");

    let (tx, rx) = channel::<Value>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });

    let mut legacy_ready = false;
    let mut backlog: Vec<Value> = Vec::new();
    loop {
        let msg = if backlog.is_empty() {
            match rx.recv() {
                Ok(m) => m,
                Err(_) => break, // stdin closed: exit
            }
        } else {
            backlog.remove(0)
        };
        let method = msg["method"].as_str().unwrap_or("").to_string();
        if method.is_empty() {
            continue; // a response to our ping
        }
        let Some(id) = msg.get("id").cloned() else {
            if method == "notifications/initialized" {
                legacy_ready = true;
            }
            continue;
        };
        let modern_meta = msg["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"]
            .as_str()
            .map(str::to_string);
        match method.as_str() {
            "server/discover" if o.modern => reply(
                &id,
                json!({"resultType": "complete", "supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}},
                       "_meta": {"io.modelcontextprotocol/serverInfo": {"name": "fake", "version": "1.0"}},
                       "instructions": "Use echo to test.", "ttlMs": 0, "cacheScope": "private"}),
            ),
            "initialize" if o.legacy => {
                reply(
                    &id,
                    json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake-legacy", "version": "0.9"}}),
                );
            }
            "initialize" => error(
                &id,
                -32601,
                "initialize is not supported; this server speaks 2026-07-28",
            ),
            _ if o.modern && modern_meta.is_some() => {
                if modern_meta.as_deref() != Some("2026-07-28") {
                    send(
                        &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32022, "message": "Unsupported protocol version", "data": {"supported": ["2026-07-28"]}}}),
                    );
                    continue;
                }
                match method.as_str() {
                    "tools/list" => {
                        // Two pages, to exercise pagination.
                        let all = tools();
                        let a = all.as_array().unwrap();
                        if msg["params"]["cursor"] == "p2" {
                            reply(
                                &id,
                                json!({"resultType": "complete", "tools": a[4..], "ttlMs": 0, "cacheScope": "private"}),
                            );
                        } else {
                            reply(
                                &id,
                                json!({"resultType": "complete", "tools": a[..4], "nextCursor": "p2", "ttlMs": 0, "cacheScope": "private"}),
                            );
                        }
                    }
                    "tools/call" => call_tool(&id, &msg["params"], &rx, &mut backlog),
                    _ => error(&id, -32601, "Method not found"),
                }
            }
            _ if o.legacy => {
                if !legacy_ready {
                    if !o.silent_pre_init {
                        error(&id, -32601, "Method not found");
                    }
                    continue;
                }
                match method.as_str() {
                    "tools/list" => {
                        // Ask the client something first, as some legacy servers do.
                        send(&json!({"jsonrpc": "2.0", "id": "srv-1", "method": "ping"}));
                        reply(&id, json!({"tools": tools()}));
                    }
                    "tools/call" => call_tool(&id, &msg["params"], &rx, &mut backlog),
                    _ => error(&id, -32601, "Method not found"),
                }
            }
            _ => error(&id, -32602, "missing _meta protocol version"),
        }
    }
}
