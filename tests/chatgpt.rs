//! Sign in with ChatGPT and plan-usage requests against an in-process server
//! standing in for OpenAI.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use whim::chatgpt::{Endpoints, Session, login, logout};
use whim::message::Message;
use whim::provider::{Api, OpenAiConfig, OpenAiProvider, Provider, ProviderError};

/// A throwaway key that exists only to sign test ID tokens.
const KEY: &[u8] = include_bytes!("fixtures/chatgpt_test_key.der");
const MODULUS: &str = "zMMcluokKViZj2Ze5I_q154sMjXAhoXa0fl2j6H3M5mkDm5zXiITK-TZWjD96c7S1y81Q6v6znb7DlRJm3HGzvV-sWxe7ybcZHC2lSgHitQWSEbDUGwzTKtW0b8hoDdtsClwMvfMGpwuDFDFIeShzmY7QYus0xtcGb-n1aQL9ltnPoPoOKcKzCB9KRJTkH4w_E8alDJQmxUdGZgN-O2xrjZvV0XbsaX4Yqupbo-aHgOxHj76F-EOumSaA0LpeleTf8iuA6J7-yudXOT4bfnu_gtFbF6lmKTY3d9Zy1MTTH-xoZAHaMlhtpBk6SJNqy8gHjYQiIE_2ZAktKzfiNR9vQ";

#[derive(Debug, Clone, Default)]
struct Request {
    path: String,
    authorization: String,
    body: String,
}

/// What the fake server does next, shared with the test.
#[derive(Default)]
struct State {
    requests: Vec<Request>,
    nonce: String,
    /// Access tokens are `at-1`, `at-2`, ... in the order they were issued.
    issued: u32,
    expires_in: u64,
    scope: String,
    /// Status and body for the next `/responses` calls.
    replies: Vec<(u16, String)>,
}

fn base64url(data: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let mut b = [0u8; 4];
        b[1..=chunk.len()].copy_from_slice(chunk);
        let n = u32::from_be_bytes(b);
        for i in 0..=chunk.len() {
            out.push(ABC[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    out
}

fn id_token(issuer: &str, nonce: &str) -> String {
    let header = json!({"alg": "RS256", "kid": "k1"}).to_string();
    let claims = json!({"iss": issuer, "aud": "oaiapp_test", "sub": "user-1",
        "email": "dev@example.com", "nonce": nonce, "exp": 4_000_000_000u64})
    .to_string();
    let signed = format!(
        "{}.{}",
        base64url(header.as_bytes()),
        base64url(claims.as_bytes())
    );
    let key = ring::signature::RsaKeyPair::from_pkcs8(KEY)
        .or_else(|_| ring::signature::RsaKeyPair::from_der(KEY))
        .unwrap();
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .unwrap();
    format!("{signed}.{}", base64url(&signature))
}

fn answer(state: &mut State, origin: &str, request: &Request) -> (u16, String) {
    match request.path.as_str() {
        "/.well-known/openid-configuration" => (
            200,
            json!({"jwks_uri": format!("{origin}/jwks"),
                   "revocation_endpoint": format!("{origin}/revoke")})
            .to_string(),
        ),
        "/jwks" => (
            200,
            json!({"keys": [{"kty": "RSA", "kid": "k1", "n": MODULUS, "e": "AQAB"}]}).to_string(),
        ),
        "/token" => {
            state.issued += 1;
            let n = state.issued;
            (
                200,
                json!({"access_token": format!("at-{n}"), "refresh_token": format!("rt-{n}"),
                       "id_token": id_token(origin, &state.nonce), "scope": state.scope,
                       "expires_in": state.expires_in})
                .to_string(),
            )
        }
        "/revoke" => (200, String::new()),
        "/v1/models" => (
            200,
            json!({"models": [{"slug": "m1", "display_name": "Model One", "visibility": "list"},
                              {"slug": "hidden", "visibility": "hide"}]})
            .to_string(),
        ),
        "/v1/responses" => state.replies.remove(0),
        other => (404, format!("no route for {other}")),
    }
}

fn handle(mut stream: TcpStream, origin: &str, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request = Request::default();
    let mut length = 0;
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    request.path = first.split(' ').nth(1).unwrap_or("").to_string();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap(),
                "authorization" => request.authorization = value.trim().to_string(),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    request.body = String::from_utf8(body).unwrap();
    let mut state = state.lock().unwrap();
    let (status, body) = answer(&mut state, origin, &request);
    state.requests.push(request);
    write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn serve() -> (Endpoints, Arc<Mutex<State>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new(State {
        expires_in: 3600,
        scope: "openid offline_access chatgpt.tokens.use.direct".into(),
        ..Default::default()
    }));
    let (shared, base) = (state.clone(), origin.clone());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            handle(stream, &base, &shared);
        }
    });
    let endpoints = Endpoints {
        issuer: origin.clone(),
        authorize: format!("{origin}/authorize"),
        token: format!("{origin}/token"),
        api: format!("{origin}/v1"),
    };
    (endpoints, state)
}

fn param(url: &str, name: &str) -> String {
    let query = url.split_once('?').unwrap().1;
    query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| {
            v.replace("%3A", ":")
                .replace("%2F", "/")
                .replace("%20", " ")
        })
        .unwrap_or_default()
}

/// Plays the browser: first a request with the wrong state, then the real one.
fn browser(url: &str, state: &Mutex<State>) {
    state.lock().unwrap().nonce = param(url, "nonce");
    let redirect = param(url, "redirect_uri");
    let good = param(url, "state");
    thread::spawn(move || {
        let host = redirect.strip_prefix("http://").unwrap();
        let (host, path) = host.split_once('/').unwrap();
        for (state, expected) in [("forged", "404"), (good.as_str(), "200")] {
            let mut stream = TcpStream::connect(host).unwrap();
            write!(
                stream,
                "GET /{path}?code=c1&state={state}&client_id=oaiapp_test HTTP/1.1\r\nHost: {host}\r\n\r\n"
            )
            .unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).unwrap();
            assert!(reply.split(' ').nth(1) == Some(expected), "{reply}");
        }
    });
}

fn sign_in(
    endpoints: &Endpoints,
    path: &std::path::Path,
    state: &Mutex<State>,
) -> (Result<String, String>, String) {
    let mut seen = String::new();
    let result = login(
        endpoints,
        path,
        &mut |url| {
            seen = url.to_string();
            browser(url, state);
        },
        Duration::from_secs(20),
    );
    (result.map(|a| a.email), seen)
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

fn provider(endpoints: &Endpoints, session: Session) -> OpenAiProvider {
    OpenAiProvider::new(OpenAiConfig {
        base_url: endpoints.api.clone(),
        model: "m1".into(),
        api: Api::Responses,
        auth: Some(Arc::new(session)),
        retry_base: Duration::from_millis(1),
        ..Default::default()
    })
}

#[test]
fn sign_in_use_the_plan_and_sign_out() {
    let (endpoints, state) = serve();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chatgpt-auth.json");

    let (email, url) = sign_in(&endpoints, &path, &state);
    assert_eq!(email.unwrap(), "dev@example.com");
    assert_eq!(param(&url, "client_id"), "dynamic_agent_client");
    assert_eq!(param(&url, "agent_name_hint"), "Whim");
    assert_eq!(param(&url, "resource"), "https://api.openai.com/v1");
    assert!(param(&url, "scope").contains("chatgpt.tokens.use.direct"));
    assert!(param(&url, "ext_agent_host_id").starts_with("urn:uuid:"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let session = Session::new(endpoints.clone(), path.clone());
    assert_eq!(
        session.models().unwrap(),
        [("m1".into(), "Model One".into())]
    );

    let done = sse(&[
        json!({"type": "response.output_text.delta", "delta": "hi"}),
        json!({"type": "response.completed", "response": {"usage": {"input_tokens": 3}}}),
    ]);
    // The token is refused once, then accepted after a refresh.
    state.lock().unwrap().replies = vec![(401, r#"{"detail":"no"}"#.into()), (200, done)];
    let mut p = provider(&endpoints, session.clone());
    let messages = [Message::system("rules"), Message::user("go")];
    let reply = p.complete(&messages, &[], &mut |_| {}, None).unwrap();
    assert_eq!(
        (reply.content.as_str(), reply.usage.prompt_tokens),
        ("hi", 3)
    );

    let requests = state.lock().unwrap().requests.clone();
    let sent: Vec<&Request> = requests
        .iter()
        .filter(|r| r.path == "/v1/responses")
        .collect();
    assert_eq!(sent[0].authorization, "Bearer at-1");
    assert_eq!(sent[1].authorization, "Bearer at-2");
    let body: Value = serde_json::from_str(&sent[1].body).unwrap();
    assert_eq!(
        (&body["store"], &body["stream"]),
        (&json!(false), &json!(true))
    );
    let refresh = &requests
        .iter()
        .filter(|r| r.path == "/token")
        .nth(1)
        .unwrap()
        .body;
    assert!(refresh.contains("grant_type=refresh_token"), "{refresh}");
    assert!(
        refresh.contains("client_id=oaiapp_test&refresh_token=rt-1"),
        "{refresh}"
    );

    // Signing out revokes the newest token and keeps the registration.
    assert!(logout(&endpoints, &path, false).unwrap());
    assert!(session.account().is_none());
    let last = state.lock().unwrap().requests.last().unwrap().clone();
    assert!(
        last.path == "/revoke" && last.body.contains("token=rt-2"),
        "{last:?}"
    );
    let error = p.complete(&messages, &[], &mut |_| {}, None).unwrap_err();
    assert!(error.to_string().contains("whim login"), "{error}");

    let (email, url) = sign_in(&endpoints, &path, &state);
    assert!(email.is_ok(), "{email:?}");
    assert_eq!(param(&url, "client_id"), "oaiapp_test");
    assert!(param(&url, "agent_name_hint").is_empty());
}

#[test]
fn expired_tokens_are_refreshed_and_a_spent_plan_is_not_retried() {
    let (endpoints, state) = serve();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chatgpt-auth.json");
    state.lock().unwrap().expires_in = 0;
    sign_in(&endpoints, &path, &state).0.unwrap();

    let failed = sse(&[json!({"type": "response.failed", "response": {"error": {
        "code": "subscription_sharing_usage_limit_exceeded", "message": "used up"}}})]);
    state.lock().unwrap().replies = vec![(200, failed)];
    let mut p = provider(&endpoints, Session::new(endpoints.clone(), path));
    let error = p
        .complete(&[Message::user("go")], &[], &mut |_| {}, None)
        .unwrap_err();
    assert!(
        matches!(error, ProviderError::Http { status: 429, .. }),
        "{error}"
    );
    let requests = state.lock().unwrap().requests.clone();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.path == "/v1/responses")
            .count(),
        1
    );
    let call = requests.iter().find(|r| r.path == "/v1/responses").unwrap();
    assert_eq!(
        call.authorization, "Bearer at-2",
        "refreshed before the request"
    );
}

#[test]
fn file_tools_never_open_the_token_file() {
    let (endpoints, state) = serve();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chatgpt-auth.json");
    sign_in(&endpoints, &path, &state).0.unwrap();

    // A workspace that contains the config directory, such as a home folder.
    let workspace = whim::workspace::Workspace::new(dir.path()).unwrap();
    assert!(workspace.resolve("chatgpt-auth.json").is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&path, dir.path().join("innocent.txt")).unwrap();
        assert!(workspace.resolve("innocent.txt").is_err());
    }
    let mut found = Vec::new();
    whim::walk::walk_files(
        &workspace,
        workspace.root(),
        100,
        None,
        &mut Default::default(),
        |file| {
            found.push(file.rel);
            true
        },
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn sign_in_without_plan_permission_saves_no_tokens() {
    let (endpoints, state) = serve();
    state.lock().unwrap().scope = "openid profile email".into();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chatgpt-auth.json");
    let error = sign_in(&endpoints, &path, &state).0.unwrap_err();
    assert!(error.contains("not allowed"), "{error}");
    assert!(Session::new(endpoints, path).account().is_none());
}
