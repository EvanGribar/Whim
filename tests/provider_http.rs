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
    let flag = cancel_after(1000);
    let mut shown = String::new();
    let mut beats = 0;
    let t = std::time::Instant::now();
    let r = p.complete(
        &[Message::user("hi")],
        &[],
        &mut |ev| match ev {
            StreamEvent::Text(s) => shown.push_str(s),
            StreamEvent::Progress(_) => beats += 1,
            StreamEvent::Notice(_) => {}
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

fn quick(base: &str) -> OpenAiProvider {
    OpenAiProvider::new(OpenAiConfig {
        base_url: base.into(),
        stream: false,
        retry_base: std::time::Duration::from_millis(5),
        ..Default::default()
    })
}

fn ok_reply() -> String {
    let body = json!({"choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]});
    http("200 OK", "application/json", &body.to_string())
}

#[test]
fn temporary_failures_are_retried_and_others_are_not() {
    let busy = || http("503 Service Unavailable", "text/plain", "Loading model");
    let (base, seen) = serve(vec![busy(), busy(), ok_reply()]);
    let mut p = quick(&base);
    let mut notices = Vec::new();
    let r = p.complete(
        &[Message::user("hi")],
        &[],
        &mut |ev| {
            if let StreamEvent::Notice(n) = ev {
                notices.push(n.to_string());
            }
        },
        None,
    );
    assert_eq!(r.unwrap().content, "ok");
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices[0].contains("503") && notices[0].contains("retry 1 of 3"));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].body, seen[2].body, "the same request is sent");
    drop(seen);

    // The limit holds.
    let (base, seen) = serve(vec![busy(), busy(), busy(), busy(), ok_reply()]);
    let r = ask(&mut quick(&base)).0;
    assert!(matches!(r, Err(ProviderError::Http { status: 503, .. })));
    assert_eq!(seen.lock().unwrap().len(), 4);

    for (status, body) in [
        ("401 Unauthorized", "bad key"),
        ("429 Too Many Requests", "insufficient_quota"),
    ] {
        let (base, seen) = serve(vec![http(status, "text/plain", body), ok_reply()]);
        assert!(ask(&mut quick(&base)).0.is_err());
        assert_eq!(seen.lock().unwrap().len(), 1, "{status}");
    }
}

#[test]
fn retry_after_is_honoured_and_a_long_one_is_reported_at_once() {
    let limited = |wait: u32| {
        format!(
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: {wait}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow"
        )
    };
    let (base, _) = serve(vec![limited(1), ok_reply()]);
    let start = std::time::Instant::now();
    assert!(ask(&mut quick(&base)).0.is_ok());
    assert!(start.elapsed().as_millis() >= 1000);

    let (base, seen) = serve(vec![limited(3600), ok_reply()]);
    let start = std::time::Instant::now();
    assert!(ask(&mut quick(&base)).0.is_err());
    assert!(start.elapsed().as_secs() < 5);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn waiting_for_a_retry_can_be_interrupted() {
    let wait =
        "HTTP/1.1 429 Slow\r\nRetry-After: 30\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (base, _) = serve(vec![wait.into()]);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let start = std::time::Instant::now();
    let r = quick(&base).complete(
        &[Message::user("hi")],
        &[],
        &mut |ev| {
            if let StreamEvent::Notice(_) = ev {
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        },
        Some(&cancel),
    );
    assert_eq!(r, Err(ProviderError::Interrupted));
    assert!(start.elapsed().as_secs() < 5);
}

#[test]
fn text_already_shown_is_never_requested_again() {
    // The stream breaks after some text, in a way that is otherwise retried.
    let chunk = "data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}\n\n";
    let broken = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 9999\r\nConnection: close\r\n\r\n{chunk}"
    );
    let (base, seen) = serve(vec![broken, ok_reply()]);
    let mut p = provider(&base, true, None);
    let (r, shown) = ask(&mut p);
    assert!(r.is_err());
    assert_eq!(shown, "par");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn refused_parameters_are_left_out_from_then_on() {
    let refuse = |msg: &str| http("400 Bad Request", "application/json", msg);
    let (base, seen) = serve(vec![
        refuse(
            "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
        ),
        refuse("Unsupported value: 'temperature' does not support 0 with this model."),
        ok_reply(),
        ok_reply(),
    ]);
    let mut p = quick(&base);
    assert!(ask(&mut p).0.is_ok());
    assert!(ask(&mut p).0.is_ok());
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert_eq!(seen[0].body["max_tokens"], 1024);
    for s in &seen[2..] {
        assert_eq!(s.body["max_completion_tokens"], 1024);
        assert_eq!(s.body.get("max_tokens"), None);
        assert_eq!(s.body.get("temperature"), None);
        assert_eq!(s.body["seed"], 0, "only what was refused is dropped");
    }
}

#[test]
fn effort_and_cache_hints_follow_the_service() {
    let payload = |base: &str, model: &str, effort: Option<&str>, cache: bool| {
        OpenAiProvider::new(OpenAiConfig {
            base_url: base.into(),
            model: model.into(),
            effort: effort.map(str::to_string),
            cache_prompt: cache,
            ..Default::default()
        })
        .build_payload(&[Message::user("hi")], &[])
    };
    let router = "https://openrouter.ai/api/v1";
    let p = payload(router, "anthropic/claude-opus-5.6", Some("high"), true);
    assert_eq!(p["reasoning"], json!({"effort": "high"}));
    assert_eq!(p["cache_control"], json!({"type": "ephemeral"}));
    assert_eq!(p.get("reasoning_effort"), None);
    for p in [
        payload(router, "anthropic/claude-opus-5.6", None, false),
        payload(router, "openai/gpt-6", None, true),
        payload("https://api.openai.com/v1", "anthropic/x", None, true),
    ] {
        assert_eq!(p.get("cache_control"), None);
        assert_eq!(p.get("reasoning"), None);
        assert_eq!(p.get("reasoning_effort"), None);
    }
    let p = payload("https://api.openai.com/v1", "gpt-6", Some("low"), true);
    assert_eq!(p["reasoning_effort"], "low");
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
