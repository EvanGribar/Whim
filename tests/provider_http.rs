//! OpenAI-compatible provider against a tiny in-process HTTP server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};
use whim::message::Message;
use whim::provider::{OpenAiConfig, OpenAiProvider, Provider, ProviderError, StreamEvent};

#[derive(Debug, Clone, Default)]
struct Seen {
    headers: Vec<String>,
    body: Value,
}

/// Serve `responses` (raw HTTP responses) to sequential connections.
fn serve(responses: Vec<String>) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    thread::spawn(move || {
        for resp in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = Vec::new();
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end().to_string();
                if line.is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                headers.push(line);
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).unwrap();
            seen2.lock().unwrap().push(Seen {
                headers,
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            });
            stream.write_all(resp.as_bytes()).unwrap();
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}/v1"), seen)
}

fn http(status: &str, ctype: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn provider(base: &str, stream: bool, key: Option<&str>) -> OpenAiProvider {
    OpenAiProvider::new(OpenAiConfig {
        base_url: base.into(),
        model: "qwen3-4b".into(),
        api_key: key.map(whim::secret::Secret::new),
        stream,
        ..Default::default()
    })
}

fn ask(p: &mut OpenAiProvider) -> (Result<whim::provider::ModelResponse, ProviderError>, String) {
    let mut shown = String::new();
    let tools = vec![
        json!({"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}),
    ];
    let r = p.complete(
        &[Message::user("hi")],
        &tools,
        &mut |ev| {
            if let StreamEvent::Text(t) = ev {
                shown.push_str(t)
            }
        },
        None,
    );
    (r, shown)
}

#[test]
fn non_streaming_roundtrip_with_llama_timings() {
    let body = json!({
        "choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
            "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a.py\"}"}}]}}],
        "usage": {"prompt_tokens": 120, "completion_tokens": 15},
        "timings": {"cache_n": 80, "prompt_n": 40}
    });
    let (base, seen) = serve(vec![http("200 OK", "application/json", &body.to_string())]);
    let mut p = provider(&base, false, Some("sk-local-test-key"));
    let (r, _) = ask(&mut p);
    let r = r.unwrap();
    assert_eq!(r.tool_calls.len(), 1);
    assert_eq!(r.tool_calls[0].arguments, json!({"path": "a.py"}));
    assert_eq!((r.usage.cache_n, r.usage.prompt_n), (80, 40));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "exactly one request, no auxiliary calls");
    assert_eq!(seen[0].body["cache_prompt"], true);
    assert_eq!(seen[0].body["stream"], false);
    assert!(
        seen[0]
            .headers
            .iter()
            .any(|h| h == "authorization: Bearer sk-local-test-key"
                || h == "Authorization: Bearer sk-local-test-key")
    );
}

#[test]
fn streaming_sse_with_text_and_tool_calls() {
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"role": "assistant", "content": "Look"}}]}),
        json!({"choices": [{"index": 0, "delta": {"content": "ing."}}]}),
        json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c0", "type": "function", "function": {"name": "read", "arguments": "{\"path\""}}]}}]}),
        json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": ": \"src/main.rs\"}"}}]}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 33, "completion_tokens": 7}, "timings": {"cache_n": 30, "prompt_n": 3}}),
    ];
    let mut sse = String::from(": keep-alive\n\n");
    for c in &chunks {
        sse.push_str(&format!("data: {c}\n\n"));
    }
    sse.push_str("data: [DONE]\n\n");
    let (base, seen) = serve(vec![http("200 OK", "text/event-stream", &sse)]);
    let mut p = provider(&base, true, None);
    let (r, shown) = ask(&mut p);
    let r = r.unwrap();
    assert_eq!(shown, "Looking.");
    assert_eq!(r.tool_calls[0].arguments, json!({"path": "src/main.rs"}));
    assert_eq!(r.usage.prompt_tokens, 33);
    assert_eq!(r.usage.cache_n, 30);
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].body["stream_options"]["include_usage"], true);
    assert!(
        !seen[0]
            .headers
            .iter()
            .any(|h| h.to_ascii_lowercase().starts_with("authorization"))
    );
}

#[test]
fn redirects_are_not_followed() {
    let (target, target_seen) = serve(vec![http("200 OK", "application/json", "{}")]);
    let redirect = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {target}/chat/completions\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (base, _) = serve(vec![redirect]);
    let mut p = provider(&base, false, Some("sk-must-not-travel-1234"));
    let (r, _) = ask(&mut p);
    assert!(
        matches!(r, Err(ProviderError::Http { status: 307, .. })),
        "{r:?}"
    );
    thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        target_seen.lock().unwrap().is_empty(),
        "the redirect target must never be contacted"
    );
}

#[test]
fn http_errors_and_garbage_bodies_are_reported() {
    let (base, _) = serve(vec![
        http(
            "500 Internal Server Error",
            "text/plain",
            "model failed to load",
        ),
        http("200 OK", "application/json", "not json at all"),
        http("200 OK", "application/json", "{\"choices\": []}"),
    ]);
    let mut p = provider(&base, false, None);
    match ask(&mut p).0 {
        Err(ProviderError::Http {
            status: 500,
            detail,
        }) => assert!(detail.contains("model failed")),
        other => panic!("{other:?}"),
    }
    assert!(matches!(ask(&mut p).0, Err(ProviderError::Malformed(_))));
    assert!(matches!(ask(&mut p).0, Err(ProviderError::Malformed(_))));
}

#[test]
fn stream_request_answered_with_plain_json_still_works() {
    let body = json!({"choices": [{"message": {"content": "plain"}, "finish_reason": "stop"}]});
    let (base, _) = serve(vec![http("200 OK", "application/json", &body.to_string())]);
    let mut p = provider(&base, true, None);
    assert_eq!(ask(&mut p).0.unwrap().content, "plain");
}

#[test]
fn connection_refused_is_a_clean_error() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", l.local_addr().unwrap());
    drop(l);
    let mut p = provider(&base, true, None);
    assert!(matches!(ask(&mut p).0, Err(ProviderError::Connection(_))));
}

/// A server that reads the request, optionally sends `prefix`, then stalls.
fn stalling_server(prefix: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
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
        stream.write_all(prefix.as_bytes()).unwrap();
        let _ = stream.flush();
        thread::sleep(std::time::Duration::from_secs(30));
    });
    format!("http://{addr}/v1")
}

fn cancel_after(ms: u64) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let f2 = flag.clone();
    thread::spawn(move || {
        thread::sleep(std::time::Duration::from_millis(ms));
        f2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    flag
}

#[test]
fn cancel_is_responsive_while_waiting_for_headers() {
    let base = stalling_server("");
    let mut p = provider(&base, true, None);
    let flag = cancel_after(200);
    let t = std::time::Instant::now();
    let r = p.complete(&[Message::user("hi")], &[], &mut |_| {}, Some(&flag));
    assert_eq!(r, Err(ProviderError::Interrupted));
    assert!(
        t.elapsed() < std::time::Duration::from_secs(2),
        "took {:?}",
        t.elapsed()
    );
}

#[test]
fn cancel_is_responsive_during_a_stalled_stream() {
    let base = stalling_server(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
    );
    let mut p = provider(&base, true, None);
    let flag = cancel_after(300);
    let mut shown = String::new();
    let mut beats = 0;
    let t = std::time::Instant::now();
    let r = p.complete(
        &[Message::user("hi")],
        &[],
        &mut |ev| match ev {
            StreamEvent::Text(s) => shown.push_str(s),
            StreamEvent::Progress(_) => beats += 1,
        },
        Some(&flag),
    );
    assert_eq!(r, Err(ProviderError::Interrupted));
    // An initial event plus heartbeats while stalled, so a UI can show elapsed time.
    assert!(beats >= 2, "{beats}");
    assert_eq!(
        shown, "partial",
        "text received before the stall is still delivered"
    );
    assert!(
        t.elapsed() < std::time::Duration::from_secs(2),
        "took {:?}",
        t.elapsed()
    );
}

/// Thinking models served by llama.cpp stream `reasoning_content` deltas, and some
/// (seen with Qwen3.5 9B) put the entire final answer there with empty `content`.
#[test]
fn streaming_reasoning_content_is_assembled_but_not_shown() {
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"role": "assistant", "content": null}}]}),
        json!({"choices": [{"index": 0, "delta": {"reasoning_content": "All tests "}}]}),
        json!({"choices": [{"index": 0, "delta": {"reasoning_content": "pass now."}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ];
    let mut sse = String::new();
    for c in &chunks {
        sse.push_str(&format!("data: {c}\n\n"));
    }
    sse.push_str("data: [DONE]\n\n");
    let (base, _) = serve(vec![http("200 OK", "text/event-stream", &sse)]);
    let mut p = provider(&base, true, None);
    let (r, shown) = ask(&mut p);
    let r = r.unwrap();
    assert_eq!(r.content, "");
    assert_eq!(r.reasoning, "All tests pass now.");
    assert_eq!(shown, "", "reasoning is not streamed as answer text");
}

#[test]
fn non_streaming_reasoning_field_variants() {
    for field in ["reasoning_content", "reasoning"] {
        let body = json!({"choices": [{"message": {"content": "", field: "thought"}, "finish_reason": "stop"}]});
        let (base, _) = serve(vec![http("200 OK", "application/json", &body.to_string())]);
        let mut p = provider(&base, false, None);
        let r = ask(&mut p).0.unwrap();
        assert_eq!(r.reasoning, "thought", "{field}");
    }
}

#[test]
fn looping_stream_is_cut_short_and_flagged() {
    let line = "Wait, let me re-check the test file one more time.\n";
    let mut sse = String::from(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Plan: read the file.\\n\"}}]}\n\n",
    );
    for _ in 0..400 {
        let chunk = json!({"choices": [{"delta": {"content": line}}]});
        sse.push_str(&format!("data: {chunk}\n\n"));
    }
    sse.push_str("data: [DONE]\n\n");
    let (base, _) = serve(vec![http("200 OK", "text/event-stream", &sse)]);
    let mut p = provider(&base, true, None);
    let (r, shown) = ask(&mut p);
    let r = r.unwrap();
    assert_eq!(r.finish_reason, whim::provider::FINISH_REPETITION);
    // Stopped long before the 400 copies (about 20 KB) were consumed.
    assert!(r.content.len() < 3_000, "{}", r.content.len());
    assert_eq!(shown, r.content);
    assert!(r.content.starts_with("Plan: read the file.\n"));
}

#[test]
fn looping_non_streamed_response_is_flagged() {
    let content = format!("Answer:\n{}", "same line again\n".repeat(200));
    let body = json!({"choices": [{"message": {"content": content}, "finish_reason": "length"}]});
    let (base, _) = serve(vec![http("200 OK", "application/json", &body.to_string())]);
    let mut p = provider(&base, false, None);
    let r = ask(&mut p).0.unwrap();
    assert_eq!(r.finish_reason, whim::provider::FINISH_REPETITION);
}

#[test]
fn looping_reasoning_stream_is_cut_short() {
    let mut sse = String::new();
    for _ in 0..400 {
        let chunk = json!({"choices": [{"delta": {"reasoning_content": "Hmm, but maybe the bug is elsewhere. "}}]});
        sse.push_str(&format!("data: {chunk}\n\n"));
    }
    sse.push_str("data: [DONE]\n\n");
    let (base, _) = serve(vec![http("200 OK", "text/event-stream", &sse)]);
    let mut p = provider(&base, true, None);
    let r = ask(&mut p).0.unwrap();
    assert_eq!(r.finish_reason, whim::provider::FINISH_REPETITION);
    assert!(r.reasoning.len() < 3_000, "{}", r.reasoning.len());
}

fn read_request(stream: &std::net::TcpStream) -> BufReader<std::net::TcpStream> {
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
    reader
}

#[test]
fn cancel_during_stalled_stream_closes_server_connection_and_reuses_provider() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (closed_tx, closed_rx) = mpsc::channel::<Instant>();
    let server = thread::spawn(move || {
        // First connection stalls mid-SSE; wait until the client closes the socket.
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = read_request(&stream);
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

        // Second connection verifies the provider recovers cleanly after cancel.
        let (mut stream, _) = listener.accept().unwrap();
        let _reader = read_request(&stream);
        let body =
            json!({"choices": [{"message": {"content": "after cancel"}, "finish_reason": "stop"}]});
        let ok = http("200 OK", "application/json", &body.to_string());
        stream.write_all(ok.as_bytes()).unwrap();
        let _ = stream.flush();
    });

    let mut p = provider(&format!("http://{addr}/v1"), true, None);
    let cancel = AtomicBool::new(false);
    let mut cancel_at: Option<Instant> = None;
    let mut shown = String::new();
    let r = p.complete(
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
    assert_eq!(r, Err(ProviderError::Interrupted));
    assert!(
        cancel_at.elapsed() < Duration::from_millis(500),
        "complete() took {:?} after cancel",
        cancel_at.elapsed()
    );
    let closed_at = closed_rx
        .recv_timeout(Duration::from_millis(500))
        .expect("server must observe connection close within 500 ms");
    assert!(
        closed_at.saturating_duration_since(cancel_at) < Duration::from_millis(500),
        "server observed close after {:?}",
        closed_at.saturating_duration_since(cancel_at)
    );

    let (r2, _) = ask(&mut p);
    assert_eq!(r2.unwrap().content, "after cancel");
    server.join().unwrap();
}

#[test]
fn cancel_while_waiting_for_headers_closes_server_connection() {
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = mpsc::channel::<()>();
    let (closed_tx, closed_rx) = mpsc::channel::<Instant>();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = read_request(&stream);
        let _ = accepted_tx.send(());
        let mut buf = [0u8; 64];
        let _ = reader.read(&mut buf);
        let _ = closed_tx.send(Instant::now());
    });

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel2 = cancel.clone();
    let (cancel_at_tx, cancel_at_rx) = mpsc::channel::<Instant>();
    thread::spawn(move || {
        accepted_rx.recv().unwrap();
        let _ = cancel_at_tx.send(Instant::now());
        cancel2.store(true, Ordering::SeqCst);
    });

    let mut p = provider(&format!("http://{addr}/v1"), true, None);
    let r = p.complete(&[Message::user("hi")], &[], &mut |_| {}, Some(&cancel));
    assert_eq!(r, Err(ProviderError::Interrupted));
    let cancel_at = cancel_at_rx.recv().unwrap();
    let closed_at = closed_rx
        .recv_timeout(Duration::from_millis(500))
        .expect("server must observe connection close within 500 ms");
    assert!(
        closed_at.saturating_duration_since(cancel_at) < Duration::from_millis(500),
        "server observed close after {:?}",
        closed_at.saturating_duration_since(cancel_at)
    );
    server.join().unwrap();
}

#[test]
fn cancel_before_request_does_not_connect() {
    use std::sync::atomic::AtomicBool;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let mut p = provider(&format!("http://{addr}/v1"), true, None);
    let cancel = AtomicBool::new(true);
    let r = p.complete(&[Message::user("hi")], &[], &mut |_| {}, Some(&cancel));
    assert_eq!(r, Err(ProviderError::Interrupted));
    assert!(
        listener.accept().is_err(),
        "pre-cancelled request must not connect to the server"
    );
}

#[test]
fn ollama_repeated_and_omitted_tool_call_indexes_assemble_distinct_calls() {
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"src/lib.rs\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_b\",\"function\":{\"name\":\"find\",\"arguments\":\"{\\\"glob\\\":\\\"*.rs\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"name\":\"edit\",\"arguments\":\"{}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let (base, _) = serve(vec![http("200 OK", "text/event-stream", sse)]);
    let mut p = provider(&base, true, None);
    let r = ask(&mut p).0.unwrap();
    assert_eq!(r.finish_reason, "tool_calls");
    assert_eq!(r.tool_calls.len(), 3);
    assert_eq!(r.tool_calls[0].name, "read");
    assert_eq!(r.tool_calls[0].arguments, json!({"path": "src/lib.rs"}));
    assert_eq!(r.tool_calls[1].name, "find");
    assert_eq!(r.tool_calls[1].arguments, json!({"glob": "*.rs"}));
    assert_eq!(r.tool_calls[2].name, "edit");
    assert_eq!(r.tool_calls[2].arguments, json!({}));
}

#[test]
fn multiline_sse_data_events_and_eof_flush() {
    // Pretty-printed JSON split across consecutive `data:` lines, plus final
    // event flushed at EOF without a trailing blank line.
    let sse = concat!(
        "event: message\n",
        "data: {\n",
        "data:   \"choices\": [{\n",
        "data:     \"delta\": {\"content\": \"hello \"}\n",
        "data:   }]\n",
        "data: }\n",
        "\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}]}\n",
        "\n",
        "data: [DONE]",
    );
    let (base, _) = serve(vec![http("200 OK", "text/event-stream", sse)]);
    let mut p = provider(&base, true, None);
    let (r, shown) = ask(&mut p);
    let r = r.unwrap();
    assert_eq!(shown, "hello world");
    assert_eq!(r.content, "hello world");
    assert_eq!(r.finish_reason, "stop");
}

#[test]
fn openrouter_http_200_error_null_and_embedded_error_objects() {
    let ok_json = json!({
        "error": null,
        "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]
    });
    let err_json = json!({
        "error": {
            "code": 400,
            "message": "The input token count (130000) exceeds the maximum number of tokens allowed (128000)."
        }
    });
    let sse_ok_then_err = concat!(
        "data: {\"error\":null,\"choices\":[{\"delta\":{\"content\":\"start\"}}]}\n\n",
        "data: {\"error\":{\"code\":429,\"message\":\"upstream rate limit exceeded\"}}\n\n",
    );
    let (base, _) = serve(vec![
        http("200 OK", "application/json", &ok_json.to_string()),
        http("200 OK", "application/json", &err_json.to_string()),
        http("200 OK", "text/event-stream", sse_ok_then_err),
    ]);

    let mut p_non_stream = provider(&base, false, None);
    assert_eq!(ask(&mut p_non_stream).0.unwrap().content, "ok");

    match ask(&mut p_non_stream).0 {
        Err(ProviderError::Http { status, detail }) => {
            assert_eq!(status, 400);
            assert!(
                whim::context::is_context_overflow(status, &detail),
                "embedded HTTP-200 overflow error must trigger compaction: {detail}"
            );
        }
        other => panic!("expected ProviderError::Http, got {other:?}"),
    }

    let mut p_stream = provider(&base, true, None);
    assert_eq!(
        ask(&mut p_stream).0,
        Err(ProviderError::Http {
            status: 429,
            detail: "upstream rate limit exceeded".into(),
        })
    );
}

#[test]
fn vllm_lmstudio_trailing_empty_finish_reason_preserves_earlier_reason() {
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );
    let (base, _) = serve(vec![http("200 OK", "text/event-stream", sse)]);
    let mut p = provider(&base, true, None);
    let r = ask(&mut p).0.unwrap();
    assert_eq!(r.content, "done");
    assert_eq!(r.finish_reason, "stop");
    assert_eq!(r.usage.prompt_tokens, 10);
}

#[test]
fn premature_eof_fails_without_finish_reason_but_succeeds_with_finish_reason() {
    let truncated = "data: {\"choices\":[{\"delta\":{\"content\":\"halfway\"}}]}\n\n";
    let no_done_with_reason = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"complete\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    );
    let (base, _) = serve(vec![
        http("200 OK", "text/event-stream", truncated),
        http("200 OK", "text/event-stream", no_done_with_reason),
    ]);
    let mut p = provider(&base, true, None);
    assert!(
        matches!(ask(&mut p).0, Err(ProviderError::Connection(_))),
        "EOF without [DONE] or finish_reason must fail as Connection"
    );
    let r = ask(&mut p).0.unwrap();
    assert_eq!(r.content, "complete");
    assert_eq!(r.finish_reason, "stop");
}

#[test]
fn llamacpp_history_replays_sanitized_tool_arguments() {
    let ok = json!({"choices": [{"message": {"content": "recovered"}, "finish_reason": "stop"}]});
    let (base, seen) = serve(vec![http("200 OK", "application/json", &ok.to_string())]);
    let mut p = provider(&base, false, None);
    let bad = whim::message::ToolCall::from_raw("c1", "write", "{\"path\": \"a\"");
    let ws = whim::message::ToolCall::from_raw("c2", "read", "   \n ");
    let messages = vec![
        Message::user("fix"),
        Message::assistant(None, vec![bad.to_msg(), ws.to_msg()]),
        Message::tool("c1", "error: invalid arguments"),
        Message::tool("c2", "ok"),
    ];
    let r = p.complete(&messages, &[], &mut |_| {}, None).unwrap();
    assert_eq!(r.content, "recovered");
    let seen = seen.lock().unwrap();
    let sent_calls = seen[0].body["messages"][1]["tool_calls"]
        .as_array()
        .unwrap();
    assert_eq!(sent_calls[0]["function"]["arguments"], "{}");
    assert_eq!(sent_calls[1]["function"]["arguments"], "{}");
}
