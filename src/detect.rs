//! What can be learned from the configured server, so that a new user does not
//! have to set a provider, a model name or token limits by hand.
//!
//! Only the configured base URL (and, for local servers, its root) is asked,
//! under the same rule as inference for where an API key may be sent. A probe
//! that fails is not an error: the fallback limits from [`crate::config`] stay.

use std::time::Duration;

use serde_json::{Value, json};

use crate::config::{self, FileConfig, Overrides, PRESETS, Settings};
use crate::provider::{is_loopback_url, key_allowed_for};

/// A port with nothing on it refuses at once; this only bounds a stuck one.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Ollama answers a load request once the model is in memory.
const LOAD_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_PROBE_BYTES: u64 = 8 * 1024 * 1024;
/// Below this an agent spends most of its window on instructions and tools.
const SMALL_WINDOW: usize = 8_192;

const LOCAL: [&str; 4] = ["llamacpp", "ollama", "lmstudio", "vllm"];

fn request(s: &Settings, url: &str, body: Option<Value>, timeout: Duration) -> Option<Value> {
    crate::provider::install_crypto_provider();
    let mut builder = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .user_agent("whim");
    if is_loopback_url(url) {
        builder = builder.proxy(None);
    }
    let agent: ureq::Agent = builder.build().into();
    let auth = s
        .api_key
        .as_ref()
        .filter(|_| key_allowed_for(url, s.allow_insecure_http))
        .map(|k| format!("Bearer {}", k.expose()));
    let mut response = match body {
        None => {
            let mut r = agent.get(url);
            if let Some(a) = &auth {
                r = r.header("Authorization", a);
            }
            r.call()
        }
        Some(body) => {
            let mut r = agent.post(url).header("Content-Type", "application/json");
            if let Some(a) = &auth {
                r = r.header("Authorization", a);
            }
            r.send(body.to_string())
        }
    }
    .ok()?;
    let text = response
        .body_mut()
        .with_config()
        .limit(MAX_PROBE_BYTES)
        .read_to_string()
        .ok()?;
    serde_json::from_str(&text).ok()
}

fn get(s: &Settings, url: &str) -> Option<Value> {
    request(s, url, None, PROBE_TIMEOUT)
}

fn base(s: &Settings) -> &str {
    s.base_url.trim_end_matches('/')
}

/// Where a local server's own API lives, next to the OpenAI-compatible one.
fn root(s: &Settings) -> &str {
    base(s).strip_suffix("/v1").unwrap_or(base(s))
}

fn items<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map_or(&[], Vec::as_slice)
}

/// Settings for an inference session. With no provider or base URL configured,
/// picks a running local server, else a hosted provider whose key is set. With
/// no model configured, asks the server for one. The notes say what was picked.
pub fn resolve(
    file: Option<FileConfig>,
    config_path: Option<std::path::PathBuf>,
    env: &dyn Fn(&str) -> Option<String>,
    o: &Overrides,
    chatgpt_signed_in: bool,
) -> Result<(Settings, Vec<String>), String> {
    let mut notes = Vec::new();
    let mut s = config::resolve(file.clone(), config_path.clone(), env, o)?;
    if !s.provider_explicit {
        let choose = |name: &str| {
            let o = Overrides {
                provider: Some(name.into()),
                ..o.clone()
            };
            config::resolve(file.clone(), config_path.clone(), env, &o)
        };
        let running = LOCAL.iter().find(|name| {
            let url = PRESETS
                .iter()
                .find(|p| p.name == **name)
                .map(|p| p.base_url);
            let probe = Settings {
                base_url: url.unwrap_or_default().into(),
                api_key: None,
                ..s.clone()
            };
            get(&probe, &format!("{}/models", base(&probe))).is_some_and(|v| v["data"].is_array())
        });
        let has = |key: &str| env(key).is_some_and(|v| !v.is_empty());
        let picked = if let Some(name) = running {
            Some((*name, "it is running on this machine"))
        } else if has("OPENAI_API_KEY") {
            Some(("openai", "OPENAI_API_KEY is set"))
        } else if has("OPENROUTER_API_KEY") {
            Some(("openrouter", "OPENROUTER_API_KEY is set"))
        } else if chatgpt_signed_in {
            Some(("chatgpt", "you are signed in to ChatGPT"))
        } else {
            None
        };
        match picked {
            Some((name, why)) => {
                s = choose(name)?;
                notes.push(format!("provider {name}: {why}"));
            }
            // The first request then fails with the address it tried.
            None => notes.push("the llamacpp preset, but no local server answered and no API key is set. Start llama.cpp, Ollama, LM Studio or vLLM, set OPENAI_API_KEY or OPENROUTER_API_KEY, run `whim login`, or pass --base-url".into()),
        }
    }
    if !s.model_explicit {
        if LOCAL.contains(&s.provider.as_str()) || is_loopback_url(&s.base_url) {
            if let Some(model) = local_model(&s) {
                notes.push(format!("model {model}"));
                s.model = model;
            }
        } else if s.api_key.is_some() || s.provider == "chatgpt" {
            // Which hosted model to pay for is the person's choice.
            let names = hosted_models(&s);
            if !names.is_empty() {
                return Err(format!(
                    "provider '{}' requires a model name: pass -m <model>, set WHIM_MODEL, or set \"model\" in your config file. It offers: {}",
                    s.provider,
                    names.join(", ")
                ));
            }
        }
    }
    Ok((s, notes))
}

/// The model to use on a local server: the loaded one, else the first listed
/// that is not an embedding model.
fn local_model(s: &Settings) -> Option<String> {
    let text_model = |id: &&str| !id.to_ascii_lowercase().contains("embed");
    if s.provider == "ollama"
        && let Some(v) = get(s, &format!("{}/api/ps", root(s)))
        && let Some(m) = items(&v, "models")
            .iter()
            .filter_map(|m| m["name"].as_str())
            .find(text_model)
    {
        return Some(m.into());
    }
    if s.provider == "lmstudio"
        && let Some(v) = get(s, &format!("{}/api/v1/models", root(s)))
        && let Some(m) = items(&v, "models")
            .iter()
            .filter(|m| m["type"] == "llm" && !items(m, "loaded_instances").is_empty())
            .find_map(|m| m["key"].as_str())
    {
        return Some(m.into());
    }
    let v = get(s, &format!("{}/models", base(s)))?;
    items(&v, "data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .find(text_model)
        .map(str::to_string)
}

/// A few of the model names a hosted provider offers, to put in an error.
fn hosted_models(s: &Settings) -> Vec<String> {
    const SHOWN: usize = 12;
    if s.provider == "chatgpt" {
        return Vec::new();
    }
    let Some(v) = get(s, &format!("{}/models", base(s))) else {
        return Vec::new();
    };
    let mut names: Vec<String> = items(&v, "data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .map(|id| crate::text::printable(id).into_owned())
        .collect();
    names.sort();
    let more = names.len().saturating_sub(SHOWN);
    names.truncate(SHOWN);
    if more > 0 {
        names.push(format!("and {more} more (see {}/models)", base(s)));
    }
    names
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Window {
    context: Option<usize>,
    max_output: Option<u32>,
}

fn count(v: &Value) -> Option<usize> {
    v.as_u64().filter(|n| *n > 0).map(|n| n as usize)
}

/// Fields that services add to their `/models` entries.
fn from_model_list(v: &Value, model: &str) -> Window {
    let list = items(v, "data");
    let Some(m) = list
        .iter()
        .find(|m| m["id"] == model)
        .or_else(|| (list.len() == 1).then(|| &list[0]))
    else {
        return Window::default();
    };
    Window {
        context: ["max_model_len", "context_length", "context_window"]
            .iter()
            .find_map(|k| count(&m[*k])),
        max_output: count(&m["max_completion_tokens"])
            .or_else(|| count(&m["top_provider"]["max_completion_tokens"]))
            .map(|n| n.min(u32::MAX as usize) as u32),
    }
}

fn ollama_window(s: &Settings, waiting: &dyn Fn(&str)) -> Option<usize> {
    let loaded = || {
        let v = get(s, &format!("{}/api/ps", root(s)))?;
        let latest = format!("{}:latest", s.model);
        let m = items(&v, "models")
            .iter()
            .find(|m| m["name"] == s.model.as_str() || m["name"] == latest.as_str())?;
        count(&m["context_length"])
    };
    if let Some(n) = loaded() {
        return Some(n);
    }
    if s.provider != "ollama" {
        return None;
    }
    // Ollama picks the window when it loads a model, and drops the start of a
    // longer prompt without saying so. Loading it now costs what the first
    // request would have.
    waiting("loading the model in Ollama to read its context window");
    request(
        s,
        &format!("{}/api/generate", root(s)),
        Some(json!({"model": s.model})),
        LOAD_TIMEOUT,
    )?;
    loaded()
}

fn lmstudio_window(s: &Settings) -> Option<usize> {
    if let Some(v) = get(s, &format!("{}/api/v1/models", root(s))) {
        let m = items(&v, "models")
            .iter()
            .find(|m| m["key"] == s.model.as_str())?;
        return items(m, "loaded_instances")
            .iter()
            .find_map(|i| count(&i["config"]["context_length"]));
    }
    let v = get(s, &format!("{}/api/v0/models", root(s)))?;
    let m = items(&v, "data")
        .iter()
        .find(|m| m["id"] == s.model.as_str())?;
    count(&m["loaded_context_length"])
}

fn openrouter_window(s: &Settings) -> Window {
    let Some(v) = get(s, &format!("{}/models/{}/endpoints", base(s), s.model)) else {
        return Window::default();
    };
    let endpoints = items(&v["data"], "endpoints");
    Window {
        // Requests are routed to an endpoint that can hold them.
        context: endpoints
            .iter()
            .filter_map(|e| count(&e["context_length"]))
            .max(),
        max_output: endpoints
            .iter()
            .filter_map(|e| count(&e["max_completion_tokens"]))
            .min()
            .map(|n| n.min(u32::MAX as usize) as u32),
    }
}

fn window(s: &Settings, waiting: &dyn Fn(&str)) -> Window {
    let only = |context| Window {
        context,
        max_output: None,
    };
    match s.provider.as_str() {
        // Neither reports limits here.
        "chatgpt" | "openai" => Window::default(),
        "openrouter" => openrouter_window(s),
        "ollama" => only(ollama_window(s, waiting)),
        "lmstudio" => only(lmstudio_window(s)),
        _ => {
            let local = is_loopback_url(&s.base_url);
            // llama.cpp: the window of one slot, which is what a request gets.
            if local
                && let Some(n) = get(s, &format!("{}/props", root(s)))
                    .and_then(|v| count(&v["default_generation_settings"]["n_ctx"]))
            {
                return only(Some(n));
            }
            let listed = get(s, &format!("{}/models", base(s)))
                .map(|v| from_model_list(&v, &s.model))
                .unwrap_or_default();
            if listed.context.is_none() && local {
                return only(ollama_window(s, waiting));
            }
            listed
        }
    }
}

/// Fit the token limits to the server's context window, leaving alone whatever
/// the user set. Does nothing the second time. Returns something worth telling
/// the person, if anything.
pub fn apply_limits(s: &mut Settings, waiting: &dyn Fn(&str)) -> Option<String> {
    if s.limits_checked {
        return None;
    }
    s.limits_checked = true;
    if s.context_budget_explicit && s.max_tokens_explicit {
        return None;
    }
    let found = window(s, waiting);
    s.fit_limits(found.context, found.max_output);
    let small = found.context.filter(|n| *n < SMALL_WINDOW)?;
    let how = if s.provider == "ollama" {
        "; set OLLAMA_CONTEXT_LENGTH=32768 where Ollama runs and restart it"
    } else {
        "; start the server with a larger one"
    };
    Some(format!(
        "the server's context window is only {small} tokens, which is very small for an agent{how}"
    ))
}
