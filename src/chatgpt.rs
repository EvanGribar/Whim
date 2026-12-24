//! "Sign in with ChatGPT" for plan usage, following OpenAI's open-source flow:
//! the user approves Whim in their browser, and requests to `api.openai.com`
//! then count against their ChatGPT plan instead of an API key.
//!
//! <https://developers.openai.com/siwc/token-sharing-open-source>
//!
//! Tokens are kept in one owner-only file next to the user config. They are
//! sent only to the endpoints in [`Endpoints`] and never printed or logged.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ring::rand::SecureRandom;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::provider::{TokenSource, install_crypto_provider, url_origin};
use crate::secret::Secret;

/// The plan-usage API. The access token is never sent anywhere else.
pub const API_BASE_URL: &str = "https://api.openai.com/v1";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const NEW_CLIENT: &str = "dynamic_agent_client";
const APP_NAME: &str = "Whim";
const CALLBACK_PATH: &str = "/auth/callback";
/// Refresh this long before the access token expires.
const REFRESH_MARGIN: u64 = 300;

/// Where the sign-in flow talks to. Only tests use anything but the default.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub issuer: String,
    pub authorize: String,
    pub token: String,
    pub api: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            issuer: "https://auth.openai.com".into(),
            authorize: "https://auth.openai.com/api/accounts/authorize".into(),
            token: "https://auth.openai.com/api/accounts/oauth/token".into(),
            api: API_BASE_URL.into(),
        }
    }
}

/// What the credential file holds. The registration (`host_id`, `client_id`)
/// outlives a logout; the tokens do not.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    host_id: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    /// Unix seconds.
    #[serde(default)]
    expires_at: u64,
}

/// The signed-in account, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub email: String,
}

/// The credential file, its lock and its temporary copies start with this.
const AUTH_PREFIX: &str = "chatgpt-auth.";

/// The credential file next to the user config file.
pub fn auth_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name(format!("{AUTH_PREFIX}json"))
}

/// Whether `path` names a credential file, which Whim's file tools never open:
/// the workspace can contain the config directory, for example a home folder.
pub(crate) fn is_auth_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().starts_with(AUTH_PREFIX))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn read_store(path: &Path) -> Result<Stored, String> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Stored::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Replaces the file atomically. `NamedTempFile` is created owner-only on Unix.
fn write_store(path: &Path, store: &Stored) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("cannot save {}: {e}", path.display());
    let dir = parent_dir(path);
    fs::create_dir_all(dir).map_err(fail)?;
    let mut file = tempfile::Builder::new()
        .prefix(AUTH_PREFIX)
        .tempfile_in(dir)
        .map_err(fail)?;
    let data = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    file.write_all(&data).map_err(fail)?;
    file.persist(path).map_err(|e| fail(e.error))?;
    Ok(())
}

/// Held while the file is changed, so two processes never spend the same
/// single-use refresh token. Released when dropped, or when the process ends.
fn lock(path: &Path) -> Result<fs::File, String> {
    let lock_path = path.with_extension("lock");
    let fail = |e: std::io::Error| format!("cannot lock {}: {e}", lock_path.display());
    fs::create_dir_all(parent_dir(path)).map_err(fail)?;
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let file = options.open(&lock_path).map_err(fail)?;
        // SAFETY: `file` owns a valid descriptor for the duration of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(fail(std::io::Error::last_os_error()));
        }
        Ok(file)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // No sharing: a second open fails until the first handle is closed.
        options.share_mode(0);
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            match options.open(&lock_path) {
                Ok(file) => return Ok(file),
                Err(e) if Instant::now() > until => return Err(fail(e)),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "cannot read random bytes".to_string())?;
    Ok(bytes)
}

const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(data: &[u8]) -> String {
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let mut b = [0u8; 3];
        b[..chunk.len()].copy_from_slice(chunk);
        let n = u32::from_be_bytes([0, b[0], b[1], b[2]]);
        for i in 0..=chunk.len() {
            out.push(BASE64URL[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    out
}

fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut n) = (0u32, 0u32);
    for c in text.trim_end_matches('=').bytes() {
        let v = BASE64URL.iter().position(|&a| a == c)? as u32;
        n = (n << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
        }
    }
    Some(out)
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match escaped {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_string(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn agent(url: &str) -> ureq::Agent {
    install_crypto_provider();
    let mut builder = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .user_agent("whim");
    if crate::provider::is_loopback_url(url) {
        builder = builder.proxy(None);
    }
    builder.build().into()
}

fn read_json(
    url: &str,
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<(u16, Value), String> {
    let response = response.map_err(|e| format!("{url}: {e}"))?;
    let status = response.status().as_u16();
    let mut raw = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(1 << 20)
        .read_to_end(&mut raw)
        .map_err(|e| format!("{url}: {e}"))?;
    Ok((status, serde_json::from_slice(&raw).unwrap_or(Value::Null)))
}

/// The OAuth error code of a failed response. Never the whole body.
fn error_code(body: &Value) -> &str {
    body["error"]["code"]
        .as_str()
        .or(body["error"].as_str())
        .unwrap_or("unknown error")
}

fn post_form(url: &str, form: &[(&str, &str)]) -> Result<(u16, Value), String> {
    let response = agent(url)
        .post(url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(query_string(form).as_bytes());
    read_json(url, response)
}

fn get_json(url: &str, bearer: Option<&str>) -> Result<Value, String> {
    let mut request = agent(url).get(url);
    if let Some(token) = bearer {
        request = request.header("Authorization", &format!("Bearer {token}"));
    }
    let (status, body) = read_json(url, request.call())?;
    if status != 200 {
        return Err(format!("{url}: HTTP {status}: {}", error_code(&body)));
    }
    Ok(body)
}

/// A URL from the discovery document, which must stay on the issuer's origin.
fn discovered(endpoints: &Endpoints, field: &str) -> Result<String, String> {
    let url = format!("{}/.well-known/openid-configuration", endpoints.issuer);
    let value = get_json(&url, None)?[field]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("{url}: no {field}"))?;
    if url_origin(&value) != url_origin(&endpoints.issuer) {
        return Err(format!("{url}: {field} points to another site"));
    }
    Ok(value)
}

/// Checks signature, issuer, audience, expiry and nonce, and returns the claims.
fn verify_id_token(
    token: &str,
    keys: &Value,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    now: u64,
) -> Result<Value, String> {
    let bad = |why: &str| format!("the ID token is not valid: {why}");
    let mut parts = token.split('.');
    let (Some(header64), Some(claims64), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("wrong shape"));
    };
    let json = |part: &str| -> Result<Value, String> {
        base64url_decode(part)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| bad("unreadable"))
    };
    let header = json(header64)?;
    if header["alg"] != "RS256" {
        return Err(bad("unexpected algorithm"));
    }
    let key = keys["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|k| k["kty"] == "RSA" && k["kid"] == header["kid"])
        .ok_or_else(|| bad("unknown signing key"))?;
    let number = |name: &str| {
        key[name]
            .as_str()
            .and_then(base64url_decode)
            .ok_or_else(|| bad("unreadable signing key"))
    };
    let public = ring::signature::RsaPublicKeyComponents {
        n: number("n")?,
        e: number("e")?,
    };
    let signature = base64url_decode(signature).ok_or_else(|| bad("unreadable"))?;
    public
        .verify(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            format!("{header64}.{claims64}").as_bytes(),
            &signature,
        )
        .map_err(|_| bad("wrong signature"))?;
    let claims = json(claims64)?;
    let audience = &claims["aud"];
    let for_us = audience == client_id
        || audience
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == client_id));
    if claims["iss"] != issuer {
        Err(bad("wrong issuer"))
    } else if !for_us {
        Err(bad("issued to another app"))
    } else if claims["exp"].as_u64().is_none_or(|exp| exp + 60 < now) {
        Err(bad("expired"))
    } else if claims["nonce"] != nonce {
        Err(bad("wrong nonce"))
    } else {
        Ok(claims)
    }
}

/// Waits for the browser to come back with this attempt's `state`. Anything
/// else that reaches the port is turned away and waiting continues.
fn wait_for_callback(
    listener: &TcpListener,
    state: &str,
    timeout: Duration,
) -> Result<Vec<(String, String)>, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(query) = handle_callback(stream, state) {
                    return Ok(query);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("sign-in callback failed: {e}")),
        }
    }
    Err("no answer from the browser; run `whim login` again".into())
}

fn handle_callback(mut stream: TcpStream, state: &str) -> Option<Vec<(String, String)>> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut request = Vec::new();
    let mut chunk = [0; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") && request.len() < 16 * 1024 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => request.extend_from_slice(&chunk[..n]),
        }
    }
    let request = String::from_utf8_lossy(&request);
    let target = request.strip_prefix("GET ")?.split(' ').next()?;
    let query: Option<Vec<(String, String)>> = target
        .split_once('?')
        .filter(|(path, _)| *path == CALLBACK_PATH)
        .map(|(_, q)| {
            q.split('&')
                .filter_map(|pair| pair.split_once('='))
                .map(|(k, v)| (percent_decode(k), percent_decode(v)))
                .collect()
        })
        .filter(|q: &Vec<(String, String)>| q.iter().any(|(k, v)| k == "state" && v == state));
    let (status, message) = match &query {
        Some(q) if q.iter().any(|(k, _)| k == "error") => (
            "200 OK",
            "Sign-in was not completed. You can close this tab.",
        ),
        Some(_) => ("200 OK", "Return to the terminal. You can close this tab."),
        None => ("404 Not Found", "Not found."),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{message}",
        message.len()
    );
    query
}

/// What a token response grants.
fn apply_tokens(store: &mut Stored, body: &Value) -> Result<(), String> {
    let access = body["access_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or("the sign-in server sent no access token")?;
    store.access_token = access.to_string();
    if let Some(t) = body["refresh_token"].as_str() {
        store.refresh_token = t.to_string();
    }
    store.expires_at = now() + body["expires_in"].as_u64().unwrap_or(3600);
    Ok(())
}

/// Sign in through the browser. `open` is given the URL the user must visit.
pub fn login(
    endpoints: &Endpoints,
    path: &Path,
    open: &mut dyn FnMut(&str),
    timeout: Duration,
) -> Result<Account, String> {
    let mut store = {
        let _lock = lock(path)?;
        let mut store = read_store(path)?;
        if store.host_id.is_empty() {
            let mut b = random::<16>()?;
            b[6] = (b[6] & 0x0f) | 0x40;
            b[8] = (b[8] & 0x3f) | 0x80;
            let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
            store.host_id = format!(
                "urn:uuid:{}-{}-{}-{}-{}",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..]
            );
            write_store(path, &store)?;
        }
        store
    };

    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let state = base64url(&random::<32>()?);
    let nonce = base64url(&random::<32>()?);
    let verifier = base64url(&random::<32>()?);
    let challenge =
        base64url(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref());
    let new_client = store.client_id.is_empty();
    let client_id = if new_client {
        NEW_CLIENT
    } else {
        &store.client_id
    };
    let mut pairs = vec![
        ("client_id", client_id),
        ("ext_agent_host_id", &store.host_id),
        ("response_type", "code"),
        ("redirect_uri", &redirect),
        ("scope", SCOPES),
        ("resource", API_BASE_URL),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
    ];
    if new_client {
        pairs.push(("agent_name_hint", APP_NAME));
    } else if !store.email.is_empty() {
        // Not `id_token_hint`: a token in the URL would show in the terminal
        // and process list, and can make it too long to open on Windows.
        pairs.push(("login_hint", &store.email));
    }
    open(&format!("{}?{}", endpoints.authorize, query_string(&pairs)));

    let query = wait_for_callback(&listener, &state, timeout)?;
    let get = |name: &str| {
        query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    if let Some(error) = get("error") {
        return Err(format!(
            "sign-in was not completed: {}",
            crate::text::clip(error, 100)
        ));
    }
    let code = get("code").ok_or("the sign-in answer had no code")?;
    let issued = match (get("client_id"), new_client) {
        (Some(id), true) if !id.is_empty() && id != NEW_CLIENT => id.to_string(),
        (None, false) => store.client_id.clone(),
        (Some(id), false) if id == store.client_id => store.client_id.clone(),
        _ => return Err("the sign-in answer named an unexpected app registration".into()),
    };

    let (status, body) = post_form(
        &endpoints.token,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &issued),
            ("code", code),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("resource", API_BASE_URL),
        ],
    )?;
    if status != 200 {
        return Err(format!(
            "sign-in failed: HTTP {status}: {}",
            error_code(&body)
        ));
    }
    let id_token = body["id_token"]
        .as_str()
        .ok_or("the sign-in server sent no ID token")?;
    let keys = get_json(&discovered(endpoints, "jwks_uri")?, None)?;
    let claims = verify_id_token(id_token, &keys, &endpoints.issuer, &issued, &nonce, now())?;
    let granted = body["scope"].as_str().or(get("scope")).unwrap_or("");
    if !granted.split_whitespace().any(|s| s == PLAN_SCOPE) {
        return Err(
            "signed in, but Whim was not allowed to use your ChatGPT plan; run `whim login` again and allow it"
                .into(),
        );
    }

    let _lock = lock(path)?;
    store.client_id = issued;
    store.email = claims["email"].as_str().unwrap_or("").to_string();
    store.refresh_token.clear();
    apply_tokens(&mut store, &body)?;
    write_store(path, &store)?;
    Ok(Account { email: store.email })
}

/// Revoke the refresh token and delete the tokens. With `forget`, the app
/// registration goes too, so the next login can use another account.
/// Returns false when OpenAI did not confirm the revocation.
pub fn logout(endpoints: &Endpoints, path: &Path, forget: bool) -> Result<bool, String> {
    let _lock = lock(path)?;
    let mut store = read_store(path)?;
    let revoked = store.refresh_token.is_empty()
        || discovered(endpoints, "revocation_endpoint").is_ok_and(|url| {
            post_form(
                &url,
                &[
                    ("token", &store.refresh_token),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", &store.client_id),
                ],
            )
            .is_ok_and(|(status, _)| status == 200)
        });
    store.access_token.clear();
    store.refresh_token.clear();
    store.expires_at = 0;
    if forget {
        store.client_id.clear();
        store.email.clear();
    }
    write_store(path, &store)?;
    Ok(revoked)
}

/// Access tokens from the credential file, refreshed when they run out.
#[derive(Debug, Clone)]
pub struct Session {
    endpoints: Endpoints,
    path: PathBuf,
}

impl Session {
    pub fn new(endpoints: Endpoints, path: PathBuf) -> Self {
        Self { endpoints, path }
    }

    /// The signed-in account, if there are tokens to use.
    pub fn account(&self) -> Option<Account> {
        let store = read_store(&self.path).ok()?;
        (!store.access_token.is_empty()).then_some(Account { email: store.email })
    }

    /// The stored tokens, so they can be removed from logs and tool output.
    pub fn secrets(&self) -> Vec<String> {
        read_store(&self.path)
            .map(|s| vec![s.access_token, s.refresh_token])
            .unwrap_or_default()
    }

    /// `(slug, display name)` of the models the plan offers.
    pub fn models(&self) -> Result<Vec<(String, String)>, String> {
        let token = self.token()?;
        let url = format!("{}/models", self.endpoints.api);
        let body = get_json(&url, Some(token.expose()))?;
        Ok(body["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["visibility"] == "list")
            .filter_map(|m| {
                let slug = m["slug"].as_str()?;
                let name = m["display_name"].as_str().unwrap_or(slug);
                Some((slug.to_string(), name.to_string()))
            })
            .collect())
    }

    /// A usable access token, refreshing if it expires soon or equals `refused`.
    fn current(&self, refused: Option<&str>) -> Result<Secret, String> {
        const AGAIN: &str = "not signed in to ChatGPT; run `whim login`";
        let usable = |s: &Stored| {
            !s.access_token.is_empty()
                && s.expires_at > now() + REFRESH_MARGIN
                && refused != Some(s.access_token.as_str())
        };
        let store = read_store(&self.path)?;
        if usable(&store) {
            return Ok(Secret::new(store.access_token));
        }
        let _lock = lock(&self.path)?;
        // Another process may have refreshed while this one waited.
        let mut store = read_store(&self.path)?;
        if usable(&store) {
            return Ok(Secret::new(store.access_token));
        }
        if store.refresh_token.is_empty() {
            return Err(AGAIN.into());
        }
        let (status, body) = post_form(
            &self.endpoints.token,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &store.client_id),
                ("refresh_token", &store.refresh_token),
                ("resource", API_BASE_URL),
            ],
        )?;
        if status != 200 {
            let code = error_code(&body);
            const DEAD: [&str; 6] = [
                "invalid_grant",
                "invalid_refresh_token",
                "token_expired",
                "refresh_token_expired",
                "refresh_token_invalidated",
                "refresh_token_reused",
            ];
            if DEAD.contains(&code) {
                store.access_token.clear();
                store.refresh_token.clear();
                write_store(&self.path, &store)?;
                return Err(format!("your ChatGPT sign-in ended ({code}); {AGAIN}"));
            }
            return Err(format!(
                "cannot refresh the ChatGPT sign-in: HTTP {status}: {code}"
            ));
        }
        apply_tokens(&mut store, &body)?;
        write_store(&self.path, &store)?;
        Ok(Secret::new(store.access_token))
    }
}

impl TokenSource for Session {
    fn token(&self) -> Result<Secret, String> {
        self.current(None)
    }

    fn refresh(&self, refused: &Secret) -> Result<Secret, String> {
        self.current(Some(refused.expose()))
    }
}

/// Open `url` in the default browser. The URL is also printed, so failure is fine.
pub fn open_browser(url: &str) {
    let mut command = if cfg!(windows) {
        // Not `cmd /c start`, which would split the URL at each `&`.
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else {
        std::process::Command::new("xdg-open")
    };
    let null = std::process::Stdio::null;
    if let Ok(mut child) = command
        .arg(url)
        .stdin(null())
        .stdout(null())
        .stderr(null())
        .spawn()
    {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_encodes_digests_and_round_trips() {
        // Expected value from `openssl dgst -sha256` of "abc".
        let digest = ring::digest::digest(&ring::digest::SHA256, b"abc");
        assert_eq!(
            base64url(digest.as_ref()),
            "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0"
        );
        for n in 0..6 {
            let data: Vec<u8> = (0..n).map(|i| 250 - i).collect();
            assert_eq!(base64url_decode(&base64url(&data)).unwrap(), data);
        }
    }

    #[test]
    fn percent_coding_round_trips() {
        let text = "a b&c=d/é";
        assert_eq!(percent_decode(&percent_encode(text)), text);
        assert_eq!(percent_decode("a+b%zz%2"), "a b%zz%2");
    }
}
