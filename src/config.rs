//! Settings resolution: defaults < user config file < environment < flags.
//!
//! Workspace-local configuration is deliberately NOT supported: a repository
//! is untrusted input and must not be able to redirect prompts to another
//! endpoint or grant itself shell execution.

use std::path::PathBuf;

use serde::Deserialize;

use crate::permissions::Mode;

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
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    /// Where the key came from (env var name) — the value itself is in `api_key`.
    pub api_key_env: Option<String>,
    pub api_key: Option<String>,
    pub temperature: f64,
    pub max_tokens: u32,
    pub seed: Option<i64>,
    pub cache_prompt: bool,
    pub stream: bool,
    pub exec: Mode,
    pub write: Mode,
    pub max_turns: u32,
    pub context_budget: usize,
    pub config_path: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            provider: "llamacpp".into(),
            base_url: PRESETS[0].base_url.into(),
            model: "local".into(),
            api_key_env: None,
            api_key: None,
            temperature: 0.0,
            max_tokens: 2048,
            seed: Some(0),
            cache_prompt: true,
            stream: true,
            exec: Mode::Ask,
            write: Mode::Allow,
            max_turns: 24,
            context_budget: 12_288,
            config_path: None,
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
            preset_key_env = p.key_env;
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
    {
        s.model = m;
    }

    // API key: an explicitly named env var, else WHIM_API_KEY, else the preset's
    // conventional variable. A generic key is never sent to an unrelated endpoint.
    let key_env = o.api_key_env.clone().or(f.api_key_env.clone());
    if let Some(name) = key_env {
        s.api_key = Some(
            env(&name).ok_or_else(|| format!("API key environment variable {name} is not set"))?,
        );
        s.api_key_env = Some(name);
    } else if let Some(k) = env("WHIM_API_KEY") {
        s.api_key = Some(k);
        s.api_key_env = Some("WHIM_API_KEY".into());
    } else if let Some(name) = preset_key_env {
        if let Some(k) = env(name) {
            s.api_key = Some(k);
            s.api_key_env = Some(name.into());
        }
    }

    s.temperature = o.temperature.or(f.temperature).unwrap_or(s.temperature);
    s.max_tokens = o.max_tokens.or(f.max_tokens).unwrap_or(s.max_tokens);
    s.seed = o.seed.or(f.seed).or(s.seed);
    s.cache_prompt = !o.no_cache && f.cache_prompt.unwrap_or(true);
    s.stream = !o.no_stream && f.stream.unwrap_or(true);
    s.max_turns = o.max_turns.or(f.max_turns).unwrap_or(s.max_turns);
    s.context_budget = o
        .context_budget
        .or(f.context_budget)
        .unwrap_or(s.context_budget);
    s.exec = match (o.exec, &f.exec) {
        (Some(m), _) => m,
        (None, Some(m)) => m.parse()?,
        _ => s.exec,
    };
    s.write = match (o.write, &f.write) {
        (Some(m), _) => m,
        (None, Some(m)) => m.parse()?,
        _ => s.write,
    };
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
        assert_eq!(s.api_key.as_deref(), Some("sk-abc12345678"));
        let o = Overrides {
            api_key_env: Some("MISSING_KEY".into()),
            ..Default::default()
        };
        assert!(resolve(None, None, &env, &o).is_err());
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
}
