//! Best-effort removal of known secret values from persisted and model-bound text.

use serde_json::Value;

use crate::process::is_secret_env_name;

pub const MIN_SECRET_LEN: usize = 8;
pub const PLACEHOLDER: &str = "[REDACTED]";

/// Replaces exact occurrences of known secret strings.
///
/// Secrets come from environment variables whose names look like credentials,
/// plus explicit values such as the provider API key. Values shorter than
/// [`MIN_SECRET_LEN`] are ignored to avoid mangling ordinary text. This cannot
/// detect secrets Whim was never told about.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut v: Vec<String> = secrets
            .into_iter()
            .filter(|s| s.len() >= MIN_SECRET_LEN)
            .collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.len()));
        v.dedup();
        Self { secrets: v }
    }

    pub fn from_env(extra: impl IntoIterator<Item = String>) -> Self {
        let mut vals: Vec<String> = std::env::vars()
            .filter(|(k, _)| is_secret_env_name(k))
            .map(|(_, v)| v)
            .collect();
        vals.extend(extra);
        Self::new(vals)
    }

    pub fn text(&self, value: &str) -> String {
        let mut out = value.to_string();
        for s in &self.secrets {
            if out.contains(s.as_str()) {
                out = out.replace(s.as_str(), PLACEHOLDER);
            }
        }
        out
    }

    pub fn value(&self, value: &Value) -> Value {
        if self.secrets.is_empty() {
            return value.clone();
        }
        match value {
            Value::String(s) => Value::String(self.text(s)),
            Value::Array(a) => Value::Array(a.iter().map(|v| self.value(v)).collect()),
            Value::Object(m) => {
                Value::Object(m.iter().map(|(k, v)| (k.clone(), self.value(v))).collect())
            }
            other => other.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_nested_and_ignores_short() {
        let r = Redactor::new(vec!["sk-abcdef123456".to_string(), "short".to_string()]);
        let v = r.value(&json!({"a": ["key=sk-abcdef123456"], "b": "short"}));
        assert_eq!(v, json!({"a": ["key=[REDACTED]"], "b": "short"}));
    }
}
