//! MCP client tests against a fake stdio server (examples/mcp_fake_server.rs)
//! and an in-process Streamable HTTP server.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use whim::agent::{Agent, AgentConfig};
use whim::mcp::config::{McpServerConfig, McpServerFile, resolve_servers};
use whim::mcp::{Connected, start_all};
use whim::message::ToolCall;
use whim::permissions::{Mode, PermissionPolicy};
use whim::provider::{ScriptedProvider, text_response, tool_response};
use whim::redact::Redactor;
use whim::tools::{ErrorClass, ExternalSpec, ToolOutput};
use whim::verify::VerificationStatus;

fn fake_server() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        // Ask cargo where the example binary is: the target layout differs
        // between cargo versions, so its path cannot be derived reliably.
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let out = std::process::Command::new(cargo)
            .args([
                "build",
                "--example",
                "mcp_fake_server",
                "--message-format=json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(std::process::Stdio::inherit())
            .output()
            .unwrap();
        assert!(out.status.success(), "building the fake MCP server failed");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|m| m["target"]["name"] == "mcp_fake_server" && m["executable"].is_string())
            .map(|m| PathBuf::from(m["executable"].as_str().unwrap()))
            .expect("cargo reported no executable for mcp_fake_server")
    })
    .clone()
}

fn configs(json: Value) -> Vec<McpServerConfig> {
    let file: BTreeMap<String, McpServerFile> = serde_json::from_value(json).unwrap();
    resolve_servers(&file, &|_| None, false).unwrap()
}

fn stdio_cfg(name: &str, args: &[&str], extra: Value) -> Vec<McpServerConfig> {
    let mut entry = json!({"command": fake_server().to_string_lossy(), "args": args, "startup_timeout_secs": 20});
    for (k, v) in extra.as_object().unwrap() {
        entry[k] = v.clone();
    }
    configs(json!({ name: entry }))
}

fn start(cfgs: &[McpServerConfig], ws: &Path) -> Connected {
    let mut r = start_all(cfgs, ws);
    assert_eq!(r.len(), 1);
    match r.remove(0).result {
        Ok(c) => c,
        Err(e) => panic!("server did not start: {e}"),
    }
}

fn tool<'a>(specs: &'a [ExternalSpec], name: &str) -> &'a ExternalSpec {
    specs
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no tool {name}"))
}

fn run_tool(
    spec: &ExternalSpec,
    ws: &Path,
    args: Value,
    cancel: Option<&AtomicBool>,
) -> ToolOutput {
    let wsp = whim::workspace::Workspace::new(ws).unwrap();
    let limits = whim::tools::Limits::default();
    let obs = whim::context::ObservationStore::new(None, 4000);
    let env = whim::tools::ToolEnv {
        ws: &wsp,
        limits: &limits,
        obs: &obs,
        jobs: &whim::jobs::JobStore::default(),
        cancel,
    };
    let map: Map<String, Value> = args.as_object().unwrap().clone();
    spec.tool.call(&env, &map)
}

fn tool_names(c: &Connected) -> Vec<String> {
    c.tools.iter().map(|t| t.local_name.clone()).collect()
}

#[test]
fn modern_stdio_server_lists_paginated_tools_and_calls_them() {
    let ws = tempfile::tempdir().unwrap();
    let c = start(
        &stdio_cfg("fake", &["--era", "modern", "--noise"], json!({})),
        ws.path(),
    );
    assert_eq!(c.protocol, "2026-07-28");
    assert_eq!(c.server_name, "fake");
    assert_eq!(c.instructions.as_deref(), Some("Use echo to test."));
    let names = tool_names(&c);
    assert_eq!(names.len(), 8, "{names:?}");
    assert!(names.contains(&"mcp__fake__echo".to_string()));
    assert!(
        names
            .iter()
            .any(|n| n.starts_with("mcp__fake__admin_list_")),
        "{names:?}"
    );
    let add = c.tools.iter().find(|t| t.remote_name == "add").unwrap();
    assert!(add.parameters.get("$schema").is_none());

    let specs = c.specs();
    let out = run_tool(
        tool(&specs, "mcp__fake__echo"),
        ws.path(),
        json!({"text": "hi"}),
        None,
    );
    assert!(out.ok, "{out:?}");
    assert_eq!(out.text, "echo: hi");
    let out = run_tool(
        tool(&specs, "mcp__fake__add"),
        ws.path(),
        json!({"a": 2, "b": 3}),
        None,
    );
    assert!(out.text.contains("\"sum\": 5"), "{}", out.text);
    let out = run_tool(tool(&specs, "mcp__fake__fail"), ws.path(), json!({}), None);
    assert!(!out.ok);
    assert_eq!(out.error_class, ErrorClass::ToolError);
    assert_eq!(out.text, "it broke");
    let dotted = specs
        .iter()
        .find(|s| s.name.starts_with("mcp__fake__admin_list_"))
        .unwrap();
    assert_eq!(run_tool(dotted, ws.path(), json!({}), None).text, "listed");
}

#[test]
fn legacy_stdio_servers_use_initialize() {
    let ws = tempfile::tempdir().unwrap();
    // Build the fake executable before timing the protocol handshake.
    let cfg = stdio_cfg("old", &["--era", "legacy"], json!({}));
    let t0 = Instant::now();
    let c = start(&cfg, ws.path());
    assert_eq!(c.protocol, "2025-06-18");
    assert_eq!(c.server_name, "fake-legacy");
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "a legacy error answer must not wait for the probe timeout"
    );
    // tools/list made the server ping us first; the call still works.
    let specs = c.specs();
    assert_eq!(
        run_tool(
            tool(&specs, "mcp__old__echo"),
            ws.path(),
            json!({"text": "x"}),
            None
        )
        .text,
        "echo: x"
    );
}

#[test]
fn legacy_server_that_ignores_the_probe_falls_back_after_timeout() {
    let ws = tempfile::tempdir().unwrap();
    let c = start(
        &stdio_cfg(
            "quiet",
            &["--era", "legacy", "--silent-pre-init"],
            json!({}),
        ),
        ws.path(),
    );
    assert_eq!(c.protocol, "2025-06-18");
}

#[test]
fn slow_modern_server_still_answers_the_probe() {
    let ws = tempfile::tempdir().unwrap();
    let c = start(
        &stdio_cfg(
            "slow",
            &["--era", "modern", "--delay-start-ms", "3500"],
            json!({}),
        ),
        ws.path(),
    );
    assert_eq!(c.protocol, "2026-07-28");
    assert_eq!(c.tools.len(), 8);
}

#[test]
fn crash_timeout_cancel_and_restart() {
    let ws = tempfile::tempdir().unwrap();
    let c = start(
        &stdio_cfg("f", &["--era", "dual"], json!({"timeout_secs": 0.5})),
        ws.path(),
    );
    let specs = c.specs();

    let out = run_tool(tool(&specs, "mcp__f__crash"), ws.path(), json!({}), None);
    assert_eq!(out.error_class, ErrorClass::ServerError, "{out:?}");
    assert!(out.text.contains("closed"), "{}", out.text);
    // The next call restarts the server.
    assert_eq!(
        run_tool(
            tool(&specs, "mcp__f__echo"),
            ws.path(),
            json!({"text": "back"}),
            None
        )
        .text,
        "echo: back"
    );

    let t0 = Instant::now();
    let out = run_tool(
        tool(&specs, "mcp__f__sleep"),
        ws.path(),
        json!({"ms": 5000}),
        None,
    );
    assert_eq!(out.error_class, ErrorClass::ServerError);
    assert!(out.text.contains("did not answer"), "{}", out.text);
    assert!(t0.elapsed() < Duration::from_secs(3));

    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        c2.store(true, Ordering::SeqCst);
    });
    let out = run_tool(
        tool(&specs, "mcp__f__sleep"),
        ws.path(),
        json!({"ms": 5000}),
        Some(&cancel),
    );
    assert_eq!(out.error_class, ErrorClass::Interrupted, "{out:?}");
    // Still usable after a cancelled call.
    assert_eq!(
        run_tool(
            tool(&specs, "mcp__f__echo"),
            ws.path(),
            json!({"text": "ok"}),
            None
        )
        .text,
        "echo: ok"
    );
}

#[test]
fn env_and_startup_failures() {
    let ws = tempfile::tempdir().unwrap();
    let c = start(
        &stdio_cfg("e", &[], json!({"env": {"FAKE_ACCESS_TOKEN": "abc"}})),
        ws.path(),
    );
    let specs = c.specs();
    assert_eq!(
        run_tool(
            tool(&specs, "mcp__e__env"),
            ws.path(),
            json!({"name": "FAKE_ACCESS_TOKEN"}),
            None
        )
        .text,
        "abc"
    );

    let bad = configs(json!({"nope": {"command": "whim-no-such-binary-xyz"}}));
    let r = start_all(&bad, ws.path());
    let e = r[0].result.as_ref().err().unwrap();
    assert!(e.contains("cannot start"), "{e}");
}

#[test]
fn agent_runs_mcp_tools_under_permissions_and_verification() {
    let ws = tempfile::tempdir().unwrap();
    let c = start(&stdio_cfg("fs", &["--era", "modern"], json!({})), ws.path());
    let p = ScriptedProvider::new(vec![
        tool_response(vec![ToolCall::new(
            "1",
            "load_tools",
            json!({"names": ["mcp__fs__touch"]}),
        )]),
        tool_response(vec![ToolCall::new(
            "2",
            "mcp__fs__touch",
            json!({"path": "made.txt"}),
        )]),
        text_response("done"),
    ]);
    let mut perms = PermissionPolicy::default();
    perms.mcp_servers.insert("fs".into(), Mode::Allow);
    let cfg = AgentConfig {
        persist: false,
        ..Default::default()
    };
    let mut a = Agent::new(
        ws.path(),
        Box::new(p.clone()),
        cfg,
        perms,
        Redactor::default(),
    )
    .unwrap();
    assert!(a.add_external_tools(c.specs()).is_empty());
    // Optional by default: only listed in load_tools' description.
    let first = a.active_tools().join(",");
    assert!(!first.contains("mcp__fs__touch"), "{first}");
    let r = a.run("make a file");
    assert_eq!(r.final_answer, "done");
    assert!(ws.path().join("made.txt").exists());
    assert!(a.active_tools().contains(&"mcp__fs__touch"));
    // A local server changed the workspace: verification must not say "no changes".
    assert_eq!(
        r.verification.status,
        VerificationStatus::Unverified,
        "{:?}",
        r.verification
    );
    let reqs = p.requests.lock().unwrap();
    let desc = serde_json::to_string(&reqs[0].1).unwrap();
    assert!(
        desc.contains("mcp__fs__echo"),
        "load_tools must name MCP tools"
    );

    // Default `ask` with no approver refuses.
    drop(reqs);
    let c = start(&stdio_cfg("fs2", &[], json!({})), ws.path());
    let p = ScriptedProvider::new(vec![
        tool_response(vec![ToolCall::new(
            "1",
            "mcp__fs2__echo",
            json!({"text": "x"}),
        )]),
        text_response("ok"),
    ]);
    let cfg = AgentConfig {
        persist: false,
        ..Default::default()
    };
    let mut a = Agent::new(
        ws.path(),
        Box::new(p.clone()),
        cfg,
        PermissionPolicy::default(),
        Redactor::default(),
    )
    .unwrap();
    a.add_external_tools(c.specs());
    a.run("echo");
    let msgs = a.messages();
    let tool_msg = msgs
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("1"))
        .unwrap();
    assert!(
        tool_msg
            .content
            .as_deref()
            .unwrap()
            .contains("permission denied")
    );
}

// ---------- Streamable HTTP ----------

#[derive(Debug, Clone)]
struct Req {
    method: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

type Handler = Box<dyn Fn(&Req) -> (u16, Vec<(String, String)>, String) + Send + Sync>;

fn serve_http(handler: Handler) -> (String, Arc<Mutex<Vec<Req>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            if reader.read_line(&mut first).unwrap_or(0) == 0 {
                continue;
            }
            let method = first.split_whitespace().next().unwrap_or("").to_string();
            let mut headers = Vec::new();
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end().to_string();
                if line.is_empty() {
                    break;
                }
                let (k, v) = line.split_once(':').unwrap();
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().unwrap();
                }
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).unwrap();
            let req = Req {
                method,
                headers,
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            };
            let (status, hdrs, body) = handler(&req);
            seen2.lock().unwrap().push(req);
            let mut resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (k, v) in hdrs {
                resp.push_str(&format!("{k}: {v}\r\n"));
            }
            resp.push_str("\r\n");
            resp.push_str(&body);
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}/mcp"), seen)
}

fn json_reply(id: &Value, result: Value) -> (u16, Vec<(String, String)>, String) {
    (
        200,
        vec![("Content-Type".into(), "application/json".into())],
        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
    )
}

fn http_tools() -> Value {
    json!([
        {"name": "query", "inputSchema": {"type": "object", "properties": {
            "region": {"type": "string", "x-mcp-header": "Region"}, "q": {"type": "string"}}}},
        {"name": "bad", "inputSchema": {"type": "object", "properties": {"n": {"type": "number", "x-mcp-header": "N"}}}}
    ])
}

#[test]
fn deferred_discovery_is_selective_and_reuses_live_schemas() {
    let (url, seen) = serve_http(Box::new(|r| {
        let id = &r.body["id"];
        match r.body["method"].as_str().unwrap() {
            "server/discover" => json_reply(id, json!({"supportedVersions": ["2026-07-28"]})),
            "tools/list" => json_reply(id, json!({"tools": http_tools()})),
            "tools/call" => json_reply(id, json!({"content":[{"type":"text","text":"rows"}]})),
            _ => panic!("unexpected request"),
        }
    }));
    let ws = tempfile::tempdir().unwrap();
    let load = |id, names: Value| {
        tool_response(vec![ToolCall::new(
            id,
            "load_tools",
            json!({"names": names}),
        )])
    };
    let p = ScriptedProvider::new(vec![
        load(
            "1",
            json!([
                "mcp__docs__query",
                "mcp__docs__bad",
                "mcp__docs__absent",
                "mcp__down__x"
            ]),
        ),
        load("2", json!(["mcp__docs__query"])),
        tool_response(vec![ToolCall::new(
            "3",
            "mcp__docs__query",
            json!({"region":"us"}),
        )]),
        text_response("done"),
    ]);
    let mut a = Agent::new(
        ws.path(),
        Box::new(p.clone()),
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::allow_all(),
        Redactor::default(),
    )
    .unwrap();
    for cfg in configs(json!({
        "docs":{"url":url,"defer":true,"tools":["query","bad","absent"]},
        "other":{"url":url,"defer":true,"tools":["query"]},
        "down":{"command":"whim-missing-executable","defer":true,"tools":["x"]}
    })) {
        a.defer_mcp(cfg);
    }
    assert_eq!(a.run("query").final_answer, "done");
    let reqs = p.requests.lock().unwrap();
    assert!(!json!(reqs[0].1).to_string().contains("x-mcp-header"));
    let second = json!(reqs[1].1).to_string();
    assert!(second.contains("x-mcp-header") && second.contains("mcp__other__query"));
    assert!(!second.contains("mcp__docs__bad") && !second.contains("mcp__docs__absent"));
    assert!(a.messages().iter().any(|m| {
        m.content.as_deref().is_some_and(|s| {
            s.contains("activated: mcp__docs__query")
                && s.contains("failed to connect to MCP server(s): down")
        })
    }));
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.iter()
            .map(|r| r.body["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["server/discover", "tools/list", "tools/call"]
    );
    assert_eq!(seen[2].header("Mcp-Param-Region"), Some("us"));
}

#[test]
fn cancelling_deferred_start_does_not_activate_the_tool() {
    let ws = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![tool_response(vec![ToolCall::new(
        "1",
        "load_tools",
        json!({"names":["mcp__slow__query"]}),
    )])]);
    let mut a = Agent::new(
        ws.path(),
        Box::new(p),
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::allow_all(),
        Redactor::default(),
    )
    .unwrap();
    let cancel = a.cancel_handle();
    let (url, _) = serve_http(Box::new(move |r| {
        cancel.store(true, Ordering::SeqCst);
        // Hold the probe open past the cancellation polling interval.
        thread::sleep(Duration::from_millis(300));
        json_reply(&r.body["id"], json!({"supportedVersions":["2026-07-28"]}))
    }));
    a.defer_mcp(configs(json!({"slow":{"url":url,"defer":true,"tools":["query"]}})).remove(0));
    assert_eq!(a.run("query").status, whim::agent::Status::Interrupted);
    assert!(!a.active_tools().contains(&"mcp__slow__query"));
}

#[test]
fn deferred_direct_call_still_needs_permission() {
    let ws = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![ToolCall::new(
            "1",
            "mcp__fs__touch",
            json!({"path":"blocked.txt"}),
        )]),
        text_response("done"),
    ]);
    let mut a = Agent::new(
        ws.path(),
        Box::new(p),
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
        Redactor::default(),
    )
    .unwrap();
    a.defer_mcp(stdio_cfg("fs", &[], json!({"defer":true,"tools":["touch"]})).remove(0));
    a.run("touch");
    assert!(!ws.path().join("blocked.txt").exists());
    assert!(a.messages().iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|s| s.contains("permission denied"))
    }));
}

#[test]
fn modern_http_server_with_headers_json_and_sse() {
    let (url, seen) = serve_http(Box::new(|r| {
        let id = &r.body["id"];
        match r.body["method"].as_str().unwrap_or("") {
            "server/discover" => json_reply(
                id,
                json!({"resultType": "complete", "supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}}),
            ),
            "tools/list" => {
                json_reply(id, json!({"resultType": "complete", "tools": http_tools()}))
            }
            "tools/call" => {
                let events = format!(
                    ": keepalive\n\ndata: {}\n\ndata: {}\n\n",
                    json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progress": 1}}),
                    json!({"jsonrpc": "2.0", "id": id, "result": {"resultType": "complete", "content": [{"type": "text", "text": format!("rows for {}", r.body["params"]["arguments"]["q"])}]}})
                );
                (
                    200,
                    vec![("Content-Type".into(), "text/event-stream".into())],
                    events,
                )
            }
            _ => (404, vec![], String::new()),
        }
    }));
    let cfg = configs(json!({"api": {"url": url, "headers": {"X-Api-Key": "k1"}}}));
    let ws = tempfile::tempdir().unwrap();
    let c = start(&cfg, ws.path());
    assert_eq!(c.protocol, "2026-07-28");
    assert_eq!(tool_names(&c), ["mcp__api__query"]);
    assert_eq!(c.skipped.len(), 1, "invalid x-mcp-header tools are skipped");
    let specs = c.specs();
    let out = run_tool(
        &specs[0],
        ws.path(),
        json!({"region": "eu west 1 ", "q": "x"}),
        None,
    );
    assert_eq!(out.text, "rows for \"x\"", "{out:?}");
    let seen = seen.lock().unwrap();
    let call = seen
        .iter()
        .find(|r| r.body["method"] == "tools/call")
        .unwrap();
    assert_eq!(call.header("mcp-method"), Some("tools/call"));
    assert_eq!(call.header("mcp-name"), Some("query"));
    assert_eq!(call.header("mcp-protocol-version"), Some("2026-07-28"));
    assert_eq!(
        call.header("mcp-param-region"),
        Some("=?base64?ZXUgd2VzdCAxIA==?=")
    );
    assert_eq!(call.header("x-api-key"), Some("k1"));
    assert_eq!(
        call.body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
        "2026-07-28"
    );
    assert!(call.header("mcp-session-id").is_none());
}

#[test]
fn legacy_http_server_gets_a_session_and_recovers_from_expiry() {
    let sessions = Arc::new(Mutex::new(0u32));
    let s2 = sessions.clone();
    let expired_once = Arc::new(AtomicBool::new(false));
    let e2 = expired_once.clone();
    let (url, seen) = serve_http(Box::new(move |r| {
        let id = &r.body["id"];
        if r.method == "DELETE" {
            return (200, vec![], String::new());
        }
        match r.body["method"].as_str().unwrap_or("") {
            // A legacy SDK answers requests without a session with a plain 400.
            "server/discover" => (400, vec![("Content-Type".into(), "application/json".into())],
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32000, "message": "Bad Request: No valid session ID provided"}}).to_string()),
            "initialize" => {
                let mut n = s2.lock().unwrap();
                *n += 1;
                let (code, h, b) = json_reply(id, json!({"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": {"name": "legacy-http", "version": "2"}}));
                let mut h = h;
                h.push(("Mcp-Session-Id".into(), format!("sess-{n}")));
                (code, h, b)
            }
            "notifications/initialized" => (202, vec![], String::new()),
            "tools/list" => json_reply(id, json!({"tools": http_tools()})),
            "tools/call" => {
                if !e2.swap(true, Ordering::SeqCst) {
                    return (404, vec![], "session not found".into());
                }
                json_reply(id, json!({"content": [{"type": "text", "text": format!("ok via {}", r.header("mcp-session-id").unwrap_or(""))}]}))
            }
            _ => (400, vec![], String::new()),
        }
    }));
    let cfg = configs(json!({"old": {"url": url}}));
    let ws = tempfile::tempdir().unwrap();
    let c = start(&cfg, ws.path());
    assert_eq!(c.protocol, "2025-11-25");
    // Legacy servers are not subject to x-mcp-header rules... but HTTP tools still are validated.
    let specs = c.specs();
    let out = run_tool(
        tool(&specs, "mcp__old__query"),
        ws.path(),
        json!({"q": "1"}),
        None,
    );
    assert_eq!(out.text, "ok via sess-2", "{out:?}");
    drop(specs);
    drop(c);
    let seen = seen.lock().unwrap();
    let list = seen
        .iter()
        .find(|r| r.body["method"] == "tools/list")
        .unwrap();
    assert_eq!(list.header("mcp-session-id"), Some("sess-1"));
    assert_eq!(list.header("mcp-protocol-version"), Some("2025-11-25"));
    assert!(list.header("mcp-method").is_none());
    assert!(
        seen.iter().any(|r| r.method == "DELETE"),
        "the session is ended on close"
    );
}
#[test]
fn legacy_http_404_jsonrpc_error_resets_session_and_delete_sends_protocol_version() {
    let sessions = Arc::new(Mutex::new(0u32));
    let s2 = sessions.clone();
    let expired_once = Arc::new(AtomicBool::new(false));
    let e2 = expired_once.clone();
    let (url, seen) = serve_http(Box::new(move |r| {
        let id = &r.body["id"];
        if r.method == "DELETE" {
            return (200, vec![], String::new());
        }
        match r.body["method"].as_str().unwrap_or("") {
            // 404 with JSON-RPC error body during discover must still fall back to legacy initialize.
            "server/discover" => (
                404,
                vec![("Content-Type".into(), "application/json".into())],
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32601, "message": "server/discover not found"}
                })
                .to_string(),
            ),
            "initialize" => {
                let mut n = s2.lock().unwrap();
                *n += 1;
                let (code, mut h, b) = json_reply(
                    id,
                    json!({
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "sdk-http", "version": "1"}
                    }),
                );
                h.push(("Mcp-Session-Id".into(), format!("sess-{n}")));
                (code, h, b)
            }
            "notifications/initialized" => (202, vec![], String::new()),
            "tools/list" => json_reply(
                id,
                json!({"tools": [{"name": "ping", "inputSchema": {"type": "object"}}]}),
            ),
            "tools/call" => {
                if !e2.swap(true, Ordering::SeqCst) {
                    // Official TS/Python/Go MCP SDKs return HTTP 404 with a JSON-RPC error body.
                    return (
                        404,
                        vec![("Content-Type".into(), "application/json".into())],
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32000, "message": "Session not found"}
                        })
                        .to_string(),
                    );
                }
                json_reply(
                    id,
                    json!({"content": [{"type": "text", "text": format!("ok via {}", r.header("mcp-session-id").unwrap_or(""))}]}),
                )
            }
            _ => (400, vec![], String::new()),
        }
    }));

    let cfg = configs(json!({"sdk": {"url": url}}));
    let ws = tempfile::tempdir().unwrap();
    let c = start(&cfg, ws.path());
    assert_eq!(c.protocol, "2025-11-25");
    // Zero-argument object schema is normalized with "properties": {}.
    assert_eq!(
        c.tools[0].parameters,
        json!({"type": "object", "properties": {}})
    );

    let specs = c.specs();
    let out = run_tool(tool(&specs, "mcp__sdk__ping"), ws.path(), json!({}), None);
    assert!(out.ok, "{out:?}");
    assert_eq!(out.text, "ok via sess-2");

    drop(specs);
    drop(c);

    let seen = seen.lock().unwrap();
    let deletes: Vec<&Req> = seen.iter().filter(|r| r.method == "DELETE").collect();
    assert!(!deletes.is_empty(), "DELETE must be sent on close");
    for del in deletes {
        assert_eq!(
            del.header("mcp-protocol-version"),
            Some("2025-11-25"),
            "DELETE must include MCP-Protocol-Version"
        );
        assert!(del.header("mcp-session-id").is_some());
    }
}

#[test]
fn servers_without_tools_capability_connect_cleanly_with_zero_tools() {
    // Legacy server advertising only resources (no capabilities.tools).
    let (legacy_url, legacy_seen) = serve_http(Box::new(|r| {
        let id = &r.body["id"];
        match r.body["method"].as_str().unwrap_or("") {
            "server/discover" => (
                400,
                vec![("Content-Type".into(), "application/json".into())],
                json!({"jsonrpc": "2.0", "id": id, "result": null, "error": {"code": -32601, "message": "not found"}})
                    .to_string(),
            ),
            "initialize" => json_reply(
                id,
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {"resources": {}},
                    "serverInfo": {"name": "res-only", "version": "1"}
                }),
            ),
            "notifications/initialized" => (202, vec![], String::new()),
            "tools/list" => (
                400,
                vec![("Content-Type".into(), "application/json".into())],
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "tools not supported"}})
                    .to_string(),
            ),
            _ => (400, vec![], String::new()),
        }
    }));

    // Modern server advertising only prompts (no capabilities.tools).
    let (modern_url, modern_seen) = serve_http(Box::new(|r| {
        let id = &r.body["id"];
        match r.body["method"].as_str().unwrap_or("") {
            "server/discover" => json_reply(
                id,
                json!({
                    "resultType": "complete",
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": {"prompts": {}}
                }),
            ),
            "tools/list" => (
                400,
                vec![("Content-Type".into(), "application/json".into())],
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "tools not supported"}})
                    .to_string(),
            ),
            _ => (404, vec![], String::new()),
        }
    }));

    let ws = tempfile::tempdir().unwrap();
    let legacy = start(&configs(json!({"res": {"url": legacy_url}})), ws.path());
    assert_eq!(legacy.protocol, "2025-06-18");
    assert!(legacy.tools.is_empty());
    assert!(
        !legacy_seen
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.body["method"] == "tools/list"),
        "tools/list must not be called when capabilities.tools is absent"
    );

    let modern = start(&configs(json!({"prm": {"url": modern_url}})), ws.path());
    assert_eq!(modern.protocol, "2026-07-28");
    assert!(modern.tools.is_empty());
    assert!(
        !modern_seen
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.body["method"] == "tools/list"),
        "tools/list must not be called when capabilities.tools is absent"
    );
}

#[test]
fn stdio_crash_fails_immediately_without_waiting_for_call_timeout() {
    let ws = tempfile::tempdir().unwrap();
    let c = start(
        &stdio_cfg(
            "fastfail",
            &["--era", "modern"],
            json!({"timeout_secs": 15}),
        ),
        ws.path(),
    );
    let specs = c.specs();
    let t0 = Instant::now();
    let out = run_tool(
        tool(&specs, "mcp__fastfail__crash"),
        ws.path(),
        json!({}),
        None,
    );
    assert_eq!(out.error_class, ErrorClass::ServerError, "{out:?}");
    assert!(out.text.contains("closed"), "{}", out.text);
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "crashed stdio server should fail immediately, took {:?}",
        t0.elapsed()
    );
}
