//! Server detection against an in-process fake that answers by path.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};
use whim::config::{Overrides, Settings};
use whim::detect;

/// Serves `route(request line, count of earlier requests)`; `None` is a 404.
fn server(
    route: impl Fn(&str, usize) -> Option<Value> + Send + 'static,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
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
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let request = first.trim().trim_end_matches(" HTTP/1.1").to_string();
            let n = {
                let mut log = log.lock().unwrap();
                log.push(request.clone());
                log.len() - 1
            };
            let (status, body) = match route(&request, n) {
                Some(v) => ("200 OK", v.to_string()),
                None => ("404 Not Found", String::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (format!("http://{addr}/v1"), seen)
}

fn settings(provider: &str, base: &str, o: Overrides) -> (Settings, Vec<String>) {
    let o = Overrides {
        provider: Some(provider.into()),
        base_url: Some(base.into()),
        ..o
    };
    detect::resolve(None, None, &|_| None, &o, false).unwrap()
}

#[test]
fn llamacpp_model_and_window_come_from_the_server() {
    let (base, _) = server(|r, _| match r {
        "GET /v1/models" => Some(json!({"data": [{"id": "qwen.gguf"}]})),
        "GET /props" => Some(json!({"default_generation_settings": {"n_ctx": 32768}})),
        _ => None,
    });
    let (mut s, notes) = settings("llamacpp", &base, Overrides::default());
    assert_eq!(s.model, "qwen.gguf");
    assert_eq!(notes, ["model qwen.gguf"]);
    assert_eq!(detect::apply_limits(&mut s, &|_| {}), None);
    assert_eq!((s.max_tokens, s.raised_max_tokens), (8192, Some(16384)));
    assert_eq!(s.context_budget, 32768 - 8192);
}

#[test]
fn vllm_window_comes_from_the_model_list() {
    let (base, _) = server(|r, _| {
        (r == "GET /v1/models").then(|| json!({"data": [{"id": "m", "max_model_len": 16384}]}))
    });
    let (mut s, _) = settings("vllm", &base, Overrides::default());
    detect::apply_limits(&mut s, &|_| {});
    assert_eq!((s.max_tokens, s.context_budget), (4096, 12288));
}

#[test]
fn ollama_is_asked_to_load_the_model_and_a_small_window_is_reported() {
    let loaded = Arc::new(Mutex::new(false));
    let now = loaded.clone();
    let (base, seen) = server(move |r, _| match r {
        "GET /v1/models" => Some(json!({"data": [{"id": "nomic-embed"}, {"id": "qwen3:4b"}]})),
        "GET /api/ps" => Some(if *now.lock().unwrap() {
            json!({"models": [{"name": "qwen3:4b", "context_length": 4096}]})
        } else {
            json!({"models": []})
        }),
        "POST /api/generate" => {
            *now.lock().unwrap() = true;
            Some(json!({"done": true}))
        }
        _ => None,
    });
    let (mut s, _) = settings("ollama", &base, Overrides::default());
    assert_eq!(s.model, "qwen3:4b", "embedding models are skipped");
    let warning = detect::apply_limits(&mut s, &|_| {}).unwrap();
    assert!(warning.contains("OLLAMA_CONTEXT_LENGTH"), "{warning}");
    assert_eq!((s.max_tokens, s.context_budget), (1024, 3072));
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|r| r == "POST /api/generate")
    );
}

#[test]
fn lmstudio_uses_the_loaded_model_and_its_window() {
    let (base, _) = server(|r, _| {
        (r == "GET /api/v1/models").then(|| {
            json!({"models": [
                {"type": "llm", "key": "idle", "loaded_instances": []},
                {"type": "llm", "key": "busy", "loaded_instances": [{"config": {"context_length": 20000}}]}
            ]})
        })
    });
    let (mut s, _) = settings("lmstudio", &base, Overrides::default());
    assert_eq!(s.model, "busy");
    detect::apply_limits(&mut s, &|_| {});
    assert_eq!((s.max_tokens, s.context_budget), (5000, 15000));
}

#[test]
fn limits_the_user_set_are_kept() {
    let (base, seen) = server(|r, _| {
        (r == "GET /props").then(|| json!({"default_generation_settings": {"n_ctx": 32768}}))
    });
    let o = Overrides {
        model: Some("m".into()),
        max_tokens: Some(500),
        context_budget: Some(9000),
        ..Default::default()
    };
    let (mut s, _) = settings("llamacpp", &base, o);
    detect::apply_limits(&mut s, &|_| {});
    assert_eq!((s.max_tokens, s.context_budget), (500, 9000));
    assert!(seen.lock().unwrap().is_empty(), "nothing to ask");

    let o = Overrides {
        model: Some("m".into()),
        max_tokens: Some(500),
        ..Default::default()
    };
    let (mut s, _) = settings("llamacpp", &base, o);
    detect::apply_limits(&mut s, &|_| {});
    assert_eq!((s.max_tokens, s.context_budget), (500, 32268));
    assert_eq!(s.raised_max_tokens, None);
}

#[test]
fn a_server_that_reports_nothing_leaves_the_fallback() {
    let (base, _) = server(|_, _| None);
    let (mut s, notes) = settings("llamacpp", &base, Overrides::default());
    assert!(notes.is_empty());
    detect::apply_limits(&mut s, &|_| {});
    assert_eq!(s.model, "local");
    assert_eq!((s.max_tokens, s.context_budget), (3072, 12288));
}
