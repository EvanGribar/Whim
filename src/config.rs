//! Settings resolution: defaults < user config file < environment < flags.
//!
//! Workspace-local configuration is deliberately NOT supported: a repository
//! is untrusted input and must not be able to redirect prompts to another
//! endpoint or grant itself shell execution.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

use crate::command_rules::CommandRules;
use crate::compat::parse_effort;
use crate::mcp::config::{McpServerConfig, McpServerFile, resolve_servers};
use crate::permissions::Mode;
use crate::provider::{is_loopback_url, url_origin};
use crate::secret::Secret;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub base_url: &'static str,
    /// Environment variable consulted for the API key when none is configured.
    pub key_env: Option<&'static str>,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        name: "llamacpp",
        base_url: "http://127.0.0.1:8080/v1",
        key_env: None,
    },
    Preset {
        name: "ollama",
        base_url: "http://127.0.0.1:11434/v1",
        key_env: None,
    },
    Preset {
        name: "lmstudio",
        base_url: "http://127.0.0.1:1234/v1",
        key_env: None,
    },
    Preset {
        name: "vllm",
        base_url: "http://127.0.0.1:8000/v1",
        key_env: None,
    },
    Preset {
        name: "openai",
        base_url: "https://api.openai.com/v1",
        key_env: Some("OPENAI_API_KEY"),
    },
    // Signed in with `whim login`; uses the ChatGPT plan, not an API key.
    Preset {
        name: "chatgpt",
        base_url: crate::chatgpt::API_BASE_URL,
        key_env: None,
    },
    Preset {
        name: "openrouter",
        base_url: "https://openrouter.ai/api/v1",
        key_env: Some("OPENROUTER_API_KEY"),
    },
];

pub fn preset(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}

/// The on-disk user config (JSON). Every field is optional.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    /// Name of the environment variable holding the API key (keys are never stored in the file).
    pub api_key_env: Option<String>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u32>,
    pub seed: Option<i64>,
    pub cache_prompt: Option<bool>,
    pub stream: Option<bool>,
    pub exec: Option<String>,
    pub write: Option<String>,
    pub max_turns: Option<u32>,
    pub context_budget: Option<usize>,
    /// Allow sending an API key over plain HTTP to a non-loopback host.
    pub allow_insecure_http: Option<bool>,
    /// Extra command prefixes that count as test runs for verification.
    pub test_commands: Option<Vec<String>>,
    /// Command prefixes that run without asking when `exec` is `ask`.
    pub allow_commands: Option<Vec<String>>,
    /// Command prefixes that are always refused.
    pub deny_commands: Option<Vec<String>>,
    /// Use a thinking model's reasoning as the answer when it returns no answer text.
    pub reasoning_answer: Option<bool>,
    /// Default permission for MCP tools: allow | ask | deny (default ask).
    pub mcp: Option<String>,
    /// MCP servers by name. `mcpServers` is accepted for pasted configs.
    #[serde(alias = "mcpServers")]
    pub mcp_servers: Option<BTreeMap<String, McpServerFile>>,
    /// Load AGENTS.md / CLAUDE.md instruction files into the system prompt (default: true).
    pub instructions: Option<bool>,
    /// Ask once for a bare restatement when a "return only X" task gets an explained answer.
    pub answer_format_retry: Option<bool>,
    /// Ask once for a test run when a task ends with untested changes (default: true).
    pub verify_nudge: Option<bool>,
    /// Parse a file after each change to it and report new syntax errors (default: true).
    pub syntax_check: Option<bool>,
    /// Reasoning effort for models that have the setting.
    pub effort: Option<String>,
    /// Extra attempts after a temporary provider failure (default 3).
    pub retries: Option<u32>,
}

/// Resolved settings. `Debug` is safe to print: `api_key` is a redacted [`Secret`].
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    /// True when `model` was explicitly provided (`--model`, `WHIM_MODEL`, or config file).
    pub model_explicit: bool,
    /// Expected API key env var for a hosted preset when `base_url` matches the preset's origin.
    pub preset_key_env: Option<&'static str>,
    /// Where the key came from (env var name) — the value itself is in `api_key`.
    pub api_key_env: Option<String>,
    pub api_key: Option<Secret>,
    pub temperature: f64,
    /// True when a provider or base URL was configured.
    pub provider_explicit: bool,
    pub max_tokens: u32,
    pub max_tokens_explicit: bool,
    /// Limit for retrying a cut-off reply. `None` when the user set `max_tokens`.
    pub raised_max_tokens: Option<u32>,
    pub seed: Option<i64>,
    pub cache_prompt: bool,
    pub stream: bool,
    pub exec: Mode,
    pub write: Mode,
    pub max_turns: u32,
    pub context_budget: usize,
    pub context_budget_explicit: bool,
    /// Set once the server has been asked for its limits.
    pub limits_checked: bool,
    pub allow_insecure_http: bool,
    pub test_commands: Vec<String>,
    pub allow_commands: Vec<String>,
    pub deny_commands: Vec<String>,
    /// Default: on for loopback (local) servers, off otherwise.
    pub reasoning_answer: bool,
    /// Default permission for MCP tools (servers may override it).
    pub mcp: Mode,
    /// True when `--mcp` was given: it then overrides per-server modes.
    pub mcp_forced: bool,
    pub mcp_servers: Vec<McpServerConfig>,
    /// Load AGENTS.md / CLAUDE.md instruction files into the system prompt.
    pub instructions: bool,
    /// Default: on.
    pub answer_format_retry: bool,
    /// Default: on.
    pub verify_nudge: bool,
    /// Default: on.
    pub syntax_check: bool,
    /// Sent only when set.
    pub effort: Option<String>,
    pub retries: u32,
    pub config_path: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            provider: "llamacpp".into(),
            base_url: PRESETS[0].base_url.into(),
            model: "local".into(),
            model_explicit: false,
            preset_key_env: None,
            api_key_env: None,
            api_key: None,
            temperature: 0.0,
            provider_explicit: false,
            max_tokens: 3072,
            max_tokens_explicit: false,
            raised_max_tokens: Some(6144),
            seed: Some(0),
            cache_prompt: true,
            stream: true,
            exec: Mode::Ask,
            write: Mode::Allow,
            max_turns: 16,
            context_budget: LOCAL_CONTEXT,
            context_budget_explicit: false,
            limits_checked: false,
            test_commands: Vec::new(),
            allow_commands: Vec::new(),
            deny_commands: Vec::new(),
            allow_insecure_http: false,
            reasoning_answer: true,
            mcp: Mode::Ask,
            mcp_forced: false,
            mcp_servers: Vec::new(),
            instructions: true,
            answer_format_retry: true,
            verify_nudge: true,
            syntax_check: true,
            effort: None,
            retries: 3,
            config_path: None,
        }
    }
}

impl Settings {
    /// Validate settings before starting an inference session (`run`, `chat`, `resume`, `continue`).
    ///
    /// Hosted presets targeting their own origin require an API key and an explicit model.
    /// Local presets, `custom`, and hosted presets with an overridden `--base-url` origin
    /// are unaffected.
    pub fn validate_for_inference(&self) -> Result<(), String> {
        if self.provider == "chatgpt" && !self.model_explicit {
            return Err(
                "provider 'chatgpt' requires a model name: run `whim models`, then pass -m <model>, set WHIM_MODEL, or set \"model\" in your config file".into(),
            );
        }
        let Some(expected_key_env) = self.preset_key_env else {
            return Ok(());
        };
        if self.api_key.is_none() {
            return Err(format!(
                "provider '{}' requires an API key: set {} (or WHIM_API_KEY, or pass --api-key-env VAR)",
                self.provider, expected_key_env
            ));
        }
        if !self.model_explicit {
            return Err(format!(
                "provider '{}' requires a model name: pass -m <model>, set WHIM_MODEL, or set \"model\" in your config file",
                self.provider
            ));
        }
        Ok(())
    }
}

/// Assumed window of a local server that does not report one. Some cut off a
/// longer prompt without saying so, so this stays small.
const LOCAL_CONTEXT: usize = 12_288;
/// Assumed window of a hosted service that does not report one. A smaller real
/// window rejects the prompt, and the agent then lowers its budget.
const HOSTED_CONTEXT: usize = 128_000;
/// A larger window is left partly unused: every request resends the history.
const MAX_CONTEXT_BUDGET: usize = 200_000;

impl Settings {
    /// Set whichever limits the user did not, from the server's context window
    /// and output limit where those are known.
    pub fn fit_limits(&mut self, window: Option<usize>, max_output: Option<u32>) {
        let assumed = if is_loopback_url(&self.base_url) {
            LOCAL_CONTEXT
        } else {
            HOSTED_CONTEXT
        };
        let size = window.unwrap_or(if self.context_budget_explicit {
            self.context_budget
        } else {
            assumed
        });
        if !self.max_tokens_explicit {
            let cap = max_output.unwrap_or(u32::MAX);
            let tokens = |n: usize| n.min(u32::MAX as usize) as u32;
            self.max_tokens = tokens((size / 4).clamp(1024, 8192)).min(cap);
            let raised = tokens((size / 2).min(32_768)).min(cap);
            self.raised_max_tokens = (raised > self.max_tokens).then_some(raised);
        }
        if !self.context_budget_explicit {
            self.context_budget = match window {
                // Leave room in the window for the reply.
                Some(w) => (w - (self.max_tokens as usize).min(w / 2)).min(MAX_CONTEXT_BUDGET),
                None => assumed,
            };
        }
    }
}

/// Overrides from command-line flags.
#[derive(Debug, Default, Clone)]
pub struct Overrides {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub api_key_env: Option<String>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u32>,
    pub seed: Option<i64>,
    pub no_cache: bool,
    pub no_stream: bool,
    pub exec: Option<Mode>,
    pub write: Option<Mode>,
    pub max_turns: Option<u32>,
    pub context_budget: Option<usize>,
    pub allow_insecure_http: bool,
    pub test_commands: Vec<String>,
    pub allow_commands: Vec<String>,
    pub deny_commands: Vec<String>,
    pub reasoning_answer: Option<bool>,
    pub mcp: Option<Mode>,
    /// Do not start any MCP server.
    pub no_mcp: bool,
    pub no_instructions: bool,
    pub answer_format_retry: Option<bool>,
    pub verify_nudge: Option<bool>,
    pub syntax_check: Option<bool>,
    pub effort: Option<String>,
    pub retries: Option<u32>,
}

pub fn default_config_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("WHIM_CONFIG") {
        return Some(PathBuf::from(p));
    }
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("whim").join("config.json"))
    } else if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(PathBuf::from(x).join("whim").join("config.json"))
    } else {
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join("whim")
                .join("config.json")
        })
    }
}

pub fn load_file(path: &std::path::Path) -> Result<Option<FileConfig>, String> {
    match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Resolve settings. `env` is injected for testability.
pub fn resolve(
    file: Option<FileConfig>,
    config_path: Option<PathBuf>,
    env: &dyn Fn(&str) -> Option<String>,
    o: &Overrides,
) -> Result<Settings, String> {
    let f = file.unwrap_or_default();
    let mut s = Settings {
        config_path,
        ..Settings::default()
    };

    let provider = o
        .provider
        .clone()
        .or_else(|| env("WHIM_PROVIDER"))
        .or(f.provider.clone());
    let explicit_url = o
        .base_url
        .clone()
        .or_else(|| env("WHIM_BASE_URL"))
        .or(f.base_url.clone());
    s.provider_explicit = provider.is_some() || explicit_url.is_some();
    let mut preset_key_env = None;
    match provider.as_deref() {
        Some("custom") => {
            s.provider = "custom".into();
            s.base_url = explicit_url
                .clone()
                .ok_or("provider 'custom' requires --base-url")?;
        }
        Some(name) => {
            let p = preset(name).ok_or_else(|| {
                let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
                format!(
                    "unknown provider {name:?} (expected one of: {}, custom)",
                    names.join(", ")
                )
            })?;
            s.provider = p.name.into();
            s.base_url = p.base_url.into();
            preset_key_env = p.key_env.zip(url_origin(p.base_url));
        }
        None => {
            if explicit_url.is_some() {
                s.provider = "custom".into();
            }
        }
    }
    if let Some(url) = explicit_url {
        s.base_url = url;
    }
    if !(s.base_url.starts_with("http://") || s.base_url.starts_with("https://")) {
        return Err(format!(
            "base URL must start with http:// or https:// (got {:?})",
            s.base_url
        ));
    }

    if let Some(m) = o
        .model
        .clone()
        .or_else(|| env("WHIM_MODEL"))
        .or(f.model.clone())
        .filter(|m| !m.trim().is_empty())
    {
        s.model = m;
        s.model_explicit = true;
    }

    // API key: an explicitly named env var, else WHIM_API_KEY, else the preset's
    // conventional variable. A preset's variable is bound to that preset's own
    // origin: overriding the base URL never carries e.g. OPENAI_API_KEY along.
    s.preset_key_env = preset_key_env.and_then(|(name, origin)| {
        (url_origin(&s.base_url).as_deref() == Some(origin.as_str())).then_some(name)
    });
    let key_env = o.api_key_env.clone().or(f.api_key_env.clone());
    if let Some(name) = key_env {
        s.api_key = Some(Secret::new(env(&name).ok_or_else(|| {
            format!("API key environment variable {name} is not set")
        })?));
        s.api_key_env = Some(name);
    } else if let Some(k) = env("WHIM_API_KEY") {
        s.api_key = Some(Secret::new(k));
        s.api_key_env = Some("WHIM_API_KEY".into());
    } else if let Some(name) = s.preset_key_env
        && let Some(k) = env(name)
    {
        s.api_key = Some(Secret::new(k));
        s.api_key_env = Some(name.into());
    }
    s.api_key = s.api_key.filter(|k| !k.expose().is_empty());
    if s.api_key.is_none() {
        s.api_key_env = None;
    }

    // The plan token is only for OpenAI, and no API key is used with it.
    if s.provider == "chatgpt" {
        if s.base_url != crate::chatgpt::API_BASE_URL {
            return Err("provider 'chatgpt' does not allow another base URL; unset --base-url, WHIM_BASE_URL and \"base_url\"".into());
        }
        s.api_key = None;
        s.api_key_env = None;
    }

    s.allow_insecure_http = o.allow_insecure_http || f.allow_insecure_http.unwrap_or(false);
    if s.api_key.is_some()
        && s.base_url.to_ascii_lowercase().starts_with("http://")
        && !is_loopback_url(&s.base_url)
        && !s.allow_insecure_http
    {
        return Err(format!(
            "refusing to send an API key over unencrypted HTTP to {}; use https:// (or --allow-insecure-http if you accept the risk)",
            s.base_url
        ));
    }

    s.temperature = o.temperature.or(f.temperature).unwrap_or(s.temperature);
    if let Some(n) = o.max_tokens.or(f.max_tokens) {
        s.max_tokens = n;
        s.max_tokens_explicit = true;
        s.raised_max_tokens = None;
    }
    s.seed = o.seed.or(f.seed).or(s.seed);
    s.cache_prompt = !o.no_cache && f.cache_prompt.unwrap_or(true);
    s.stream = !o.no_stream && f.stream.unwrap_or(true);
    s.effort = match o.effort.as_ref().or(f.effort.as_ref()) {
        Some(e) => Some(parse_effort(e)?),
        None => None,
    };
    s.retries = o.retries.or(f.retries).unwrap_or(s.retries).min(10);
    s.max_turns = o.max_turns.or(f.max_turns).unwrap_or(s.max_turns);
    if let Some(n) = o.context_budget.or(f.context_budget) {
        s.context_budget = n;
        s.context_budget_explicit = true;
    }
    s.fit_limits(None, None);
    s.test_commands = f.test_commands.clone().unwrap_or_default();
    s.test_commands.extend(o.test_commands.iter().cloned());
    s.allow_commands = f.allow_commands.clone().unwrap_or_default();
    s.allow_commands.extend(o.allow_commands.iter().cloned());
    s.deny_commands = f.deny_commands.clone().unwrap_or_default();
    s.deny_commands.extend(o.deny_commands.iter().cloned());
    // Report a mistyped rule at startup instead of silently never matching it.
    CommandRules::new(&s.allow_commands, &s.deny_commands)?;
    s.exec = match (o.exec, &f.exec) {
        (Some(m), _) => m,
        (None, Some(m)) => m.parse()?,
        _ => s.exec,
    };
    s.reasoning_answer = o
        .reasoning_answer
        .or(f.reasoning_answer)
        .unwrap_or_else(|| is_loopback_url(&s.base_url));
    s.instructions = !o.no_instructions && f.instructions.unwrap_or(true);
    s.syntax_check = o.syntax_check.or(f.syntax_check).unwrap_or(s.syntax_check);
    s.verify_nudge = o.verify_nudge.or(f.verify_nudge).unwrap_or(s.verify_nudge);
    s.answer_format_retry = o
        .answer_format_retry
        .or(f.answer_format_retry)
        .unwrap_or(s.answer_format_retry);
    s.write = match (o.write, &f.write) {
        (Some(m), _) => m,
        (None, Some(m)) => m.parse()?,
        _ => s.write,
    };
    s.mcp_forced = o.mcp.is_some();
    s.mcp = match (o.mcp, &f.mcp) {
        (Some(m), _) => m,
        (None, Some(m)) => m.parse()?,
        _ => s.mcp,
    };
    if !o.no_mcp
        && let Some(servers) = &f.mcp_servers
    {
        s.mcp_servers = resolve_servers(servers, env, s.allow_insecure_http)?;
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn test_commands_merge_file_then_flags() {
        let f: FileConfig = serde_json::from_str(r#"{"test_commands": ["just test"]}"#).unwrap();
        let o = Overrides {
            test_commands: vec!["make ci".into()],
            ..Default::default()
        };
        let s = resolve(Some(f), None, &|_| None, &o).unwrap();
        assert_eq!(s.test_commands, ["just test", "make ci"]);
    }

    #[test]
    fn only_a_default_output_limit_may_be_raised() {
        let get = |f: Option<&str>, o: Overrides| {
            let f = f.map(|f| serde_json::from_str(f).unwrap());
            let s = resolve(f, None, &|_| None, &o).unwrap();
            (s.max_tokens, s.raised_max_tokens)
        };
        assert_eq!(get(None, Overrides::default()), (3072, Some(6144)));
        let flag = Overrides {
            max_tokens: Some(1024),
            ..Default::default()
        };
        assert_eq!(get(None, flag), (1024, None));
        let file = Some(r#"{"max_tokens": 2000}"#);
        assert_eq!(get(file, Overrides::default()), (2000, None));
    }

    #[test]
    fn defaults_target_local_llamacpp_without_key() {
        let s = resolve(
            None,
            None,
            &env_of(&[("OPENAI_API_KEY", "sk-should-not-be-used")]),
            &Overrides::default(),
        )
        .unwrap();
        assert_eq!(s.base_url, "http://127.0.0.1:8080/v1");
        assert_eq!(
            s.api_key, None,
            "an OpenAI key must not be sent to a local server"
        );
        assert_eq!(s.exec, Mode::Ask);
    }

    #[test]
    fn reasoning_answer_defaults_on_only_for_local_servers() {
        let none = env_of(&[]);
        let s = resolve(None, None, &none, &Overrides::default()).unwrap();
        assert!(s.reasoning_answer, "local llama.cpp default");
        let remote = Overrides {
            provider: Some("custom".into()),
            base_url: Some("https://models.example/v1".into()),
            ..Default::default()
        };
        let s = resolve(None, None, &none, &remote).unwrap();
        assert!(!s.reasoning_answer, "hosted endpoints default off");
        let f = FileConfig {
            reasoning_answer: Some(true),
            ..Default::default()
        };
        let s = resolve(Some(f.clone()), None, &none, &remote).unwrap();
        assert!(s.reasoning_answer, "config file can enable it");
        let off = Overrides {
            reasoning_answer: Some(false),
            ..Default::default()
        };
        let s = resolve(Some(f), None, &none, &off).unwrap();
        assert!(!s.reasoning_answer, "flag wins over file");
    }

    #[test]
    fn presets_and_precedence() {
        let f = FileConfig {
            provider: Some("ollama".into()),
            model: Some("qwen3:4b".into()),
            ..Default::default()
        };
        let env = env_of(&[("WHIM_MODEL", "from-env")]);
        let s = resolve(Some(f.clone()), None, &env, &Overrides::default()).unwrap();
        assert_eq!(s.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(s.model, "from-env");
        let o = Overrides {
            model: Some("flag".into()),
            exec: Some(Mode::Deny),
            ..Default::default()
        };
        let s = resolve(Some(f), None, &env, &o).unwrap();
        assert_eq!(s.model, "flag");
        assert_eq!(s.exec, Mode::Deny);
    }

    #[test]
    fn openai_preset_uses_its_key_and_named_env_must_exist() {
        let env = env_of(&[("OPENAI_API_KEY", "sk-abc12345678")]);
        let o = Overrides {
            provider: Some("openai".into()),
            ..Default::default()
        };
        let s = resolve(None, None, &env, &o).unwrap();
        assert_eq!(
            s.api_key.as_ref().map(Secret::expose),
            Some("sk-abc12345678")
        );
        let o = Overrides {
            api_key_env: Some("MISSING_KEY".into()),
            ..Default::default()
        };
        assert!(resolve(None, None, &env, &o).is_err());
    }

    #[test]
    fn preset_key_is_bound_to_preset_origin() {
        let env = env_of(&[("OPENAI_API_KEY", "sk-openai-0123456789")]);
        for url in [
            "https://evil.example/v1",
            "https://api.openai.com.evil.example/v1",
            "http://api.openai.com/v1",
            "https://api.openai.com:8443/v1",
        ] {
            let o = Overrides {
                provider: Some("openai".into()),
                base_url: Some(url.into()),
                ..Default::default()
            };
            let s = resolve(None, None, &env, &o).unwrap();
            assert!(
                s.api_key.is_none(),
                "OPENAI_API_KEY must not follow an overridden base URL {url}"
            );
        }
        // Same origin with a different path is still the preset's endpoint.
        let o = Overrides {
            provider: Some("openai".into()),
            base_url: Some("https://API.openai.com/v1/".into()),
            ..Default::default()
        };
        assert!(resolve(None, None, &env, &o).unwrap().api_key.is_some());
    }

    #[test]
    fn refuses_keys_over_remote_plain_http() {
        let env = env_of(&[("MY_KEY", "sk-explicit-0123456789")]);
        let remote = Overrides {
            base_url: Some("http://10.0.0.5:8080/v1".into()),
            api_key_env: Some("MY_KEY".into()),
            ..Default::default()
        };
        assert!(
            resolve(None, None, &env, &remote)
                .unwrap_err()
                .contains("unencrypted HTTP")
        );
        let allowed = Overrides {
            allow_insecure_http: true,
            ..remote.clone()
        };
        assert!(
            resolve(None, None, &env, &allowed)
                .unwrap()
                .api_key
                .is_some()
        );
        let local = Overrides {
            base_url: Some("http://127.0.0.1:8080/v1".into()),
            ..remote
        };
        assert!(
            resolve(None, None, &env, &local).is_ok(),
            "loopback HTTP with a key is fine"
        );
        let nokey = Overrides {
            base_url: Some("http://10.0.0.5:8080/v1".into()),
            ..Default::default()
        };
        assert!(
            resolve(None, None, &env_of(&[]), &nokey).is_ok(),
            "remote HTTP without a key is fine"
        );
    }

    #[test]
    fn settings_debug_is_redacted() {
        let env = env_of(&[("OPENAI_API_KEY", "sk-openai-0123456789")]);
        let s = resolve(
            None,
            None,
            &env,
            &Overrides {
                provider: Some("openai".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!format!("{s:?}").contains("0123456789"));
    }

    #[test]
    fn rejects_bad_inputs() {
        let none = env_of(&[]);
        assert!(
            resolve(
                None,
                None,
                &none,
                &Overrides {
                    provider: Some("nope".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            resolve(
                None,
                None,
                &none,
                &Overrides {
                    provider: Some("custom".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            resolve(
                None,
                None,
                &none,
                &Overrides {
                    base_url: Some("file:///etc".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<FileConfig>("{\"api_key\": \"sk-x\"}").is_err(),
            "keys must not be stored in the file"
        );
    }

    #[test]
    fn hosted_preset_preflight_requires_key_and_model() {
        let none = env_of(&[]);

        // Missing key on openai and openrouter fails preflight with actionable hints.
        for (provider, expected_var) in [
            ("openai", "OPENAI_API_KEY"),
            ("openrouter", "OPENROUTER_API_KEY"),
        ] {
            let s = resolve(
                None,
                None,
                &none,
                &Overrides {
                    provider: Some(provider.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(s.preset_key_env, Some(expected_var));
            let err = s.validate_for_inference().unwrap_err();
            assert!(err.contains(expected_var), "{err}");
            assert!(err.contains("WHIM_API_KEY"), "{err}");
            assert!(err.contains("--api-key-env"), "{err}");
        }

        // Empty key string is treated as missing.
        let empty_key = env_of(&[("OPENAI_API_KEY", "")]);
        let s = resolve(
            None,
            None,
            &empty_key,
            &Overrides {
                provider: Some("openai".into()),
                model: Some("gpt-4o".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let err = s.validate_for_inference().unwrap_err();
        assert!(err.contains("OPENAI_API_KEY"), "{err}");

        // Key present but no explicit model fails preflight.
        let with_key = env_of(&[("OPENAI_API_KEY", "sk-test-key-12345")]);
        let s = resolve(
            None,
            None,
            &with_key,
            &Overrides {
                provider: Some("openai".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!s.model_explicit);
        let err = s.validate_for_inference().unwrap_err();
        assert!(err.contains("-m <model>"), "{err}");
        assert!(err.contains("WHIM_MODEL"), "{err}");
        assert!(err.contains("config"), "{err}");
        assert!(!err.contains("sk-test-key-12345"));

        // Key + explicit model via flag, env, or config file passes.
        let s_flag = resolve(
            None,
            None,
            &with_key,
            &Overrides {
                provider: Some("openai".into()),
                model: Some("gpt-4o".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(s_flag.model_explicit);
        assert!(s_flag.validate_for_inference().is_ok());

        let with_env_model = env_of(&[
            ("WHIM_API_KEY", "sk-whim-key-12345"),
            ("WHIM_MODEL", "openai/gpt-4o"),
        ]);
        let s_env = resolve(
            None,
            None,
            &with_env_model,
            &Overrides {
                provider: Some("openrouter".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(s_env.model_explicit);
        assert!(s_env.validate_for_inference().is_ok());

        let file_cfg = FileConfig {
            provider: Some("openai".into()),
            model: Some("gpt-4o-mini".into()),
            ..Default::default()
        };
        let s_file = resolve(Some(file_cfg), None, &with_key, &Overrides::default()).unwrap();
        assert!(s_file.model_explicit);
        assert!(s_file.validate_for_inference().is_ok());

        // Overriding --base-url to a different origin unbinds the preset key and skips hosted preflight.
        let s_proxy = resolve(
            None,
            None,
            &with_key,
            &Overrides {
                provider: Some("openai".into()),
                base_url: Some("https://proxy.example/v1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(s_proxy.preset_key_env, None);
        assert_eq!(s_proxy.api_key, None);
        assert!(s_proxy.validate_for_inference().is_ok());

        // Local presets and custom endpoints remain usable without a key or explicit model.
        for local in ["llamacpp", "ollama", "lmstudio", "vllm"] {
            let s_local = resolve(
                None,
                None,
                &none,
                &Overrides {
                    provider: Some(local.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(s_local.preset_key_env, None);
            assert!(s_local.validate_for_inference().is_ok());
        }
        let s_custom = resolve(
            None,
            None,
            &none,
            &Overrides {
                provider: Some("custom".into()),
                base_url: Some("https://models.example/v1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(s_custom.preset_key_env, None);
        assert!(s_custom.validate_for_inference().is_ok());
    }
}
