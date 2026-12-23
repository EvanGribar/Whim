//! Differences between OpenAI-compatible services: which parameters a model
//! accepts, which failures are temporary, and how extras such as images and
//! reasoning effort are written.

use std::time::Duration;

use serde_json::{Value, json};

use crate::message::Message;
use crate::provider::{ProviderError, url_host};

/// Reasoning effort levels. Which of them work depends on the model.
pub const EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// A server that asks for a longer wait than this is reported instead.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

pub fn parse_effort(v: &str) -> Result<String, String> {
    let v = v.trim().to_ascii_lowercase();
    if EFFORTS.contains(&v.as_str()) {
        Ok(v)
    } else {
        Err(format!(
            "effort must be one of {} (got {v:?})",
            EFFORTS.join(", ")
        ))
    }
}

pub(crate) fn is_openrouter(base_url: &str) -> bool {
    url_host(base_url).is_some_and(|h| h == "openrouter.ai" || h.ends_with(".openrouter.ai"))
}

pub(crate) fn is_claude(model: &str) -> bool {
    model.trim_start_matches('~').starts_with("anthropic/")
}

/// Replace the text of messages that carry images with content parts.
pub(crate) fn attach_images(messages: &[Message], wire: &mut Value) {
    if messages.iter().all(|m| m.images.is_empty()) {
        return;
    }
    let Some(wire) = wire.as_array_mut() else {
        return;
    };
    for (m, w) in messages.iter().zip(wire) {
        if m.images.is_empty() {
            continue;
        }
        let mut parts = vec![json!({"type": "text", "text": m.content})];
        parts.extend(m.images.iter().map(|i| i.part()));
        w["content"] = Value::Array(parts);
        if let Some(o) = w.as_object_mut() {
            o.remove("images");
        }
    }
}

/// Request parameters the model turned out not to accept.
#[derive(Debug, Default)]
pub(crate) struct Compat {
    completion_tokens: bool,
    pub no_temperature: bool,
    pub no_seed: bool,
}

impl Compat {
    pub fn max_tokens_field(&self) -> &'static str {
        if self.completion_tokens {
            "max_completion_tokens"
        } else {
            "max_tokens"
        }
    }

    /// Learn from a rejected request. Returns what changed, or `None` when
    /// nothing did, so each parameter is retried at most once.
    pub fn adapt(&mut self, status: u16, detail: &str) -> Option<&'static str> {
        if !matches!(status, 400 | 422) {
            return None;
        }
        let d = detail.to_ascii_lowercase();
        if !self.completion_tokens && names(&d, "max_completion_tokens") {
            self.completion_tokens = true;
            return Some("the model expects max_completion_tokens; using that instead");
        }
        // "must be between 0 and 1" is a wrong value, which the user should see.
        let refused = [
            "unsupported",
            "not support",
            "n't support",
            "deprecated",
            "not permitted",
            "unrecognized",
            "unknown",
        ];
        if !refused.iter().any(|r| d.contains(r)) {
            return None;
        }
        if !self.no_temperature && names(&d, "temperature") {
            self.no_temperature = true;
            return Some("the model does not accept this temperature; using its default");
        }
        if !self.no_seed && names(&d, "seed") {
            self.no_seed = true;
            return Some("the model does not accept a seed; leaving it out");
        }
        None
    }
}

/// `param` occurs in `text` as a whole word.
fn names(text: &str, param: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text.match_indices(param).any(|(i, _)| {
        !word(text[..i].chars().next_back()) && !word(text[i + param.len()..].chars().next())
    })
}

/// Whether the same request may work a little later. HTTP 500 is not included:
/// llama.cpp uses it for prompts and tool calls that would fail again.
pub(crate) fn is_temporary(e: &ProviderError, local: bool, took: Duration) -> bool {
    match e {
        ProviderError::Http {
            status: 429,
            detail,
        } => {
            // An empty account does not refill by waiting.
            let d = detail.to_ascii_lowercase();
            !["insufficient_quota", "billing", "credits"]
                .iter()
                .any(|p| d.contains(p))
        }
        ProviderError::Http { status, .. } => matches!(status, 408 | 502 | 503 | 504 | 529),
        // A local server that does not answer is not running: say so at once.
        // A request that ran into a long timeout is not sent again either.
        ProviderError::Connection(_) => !local && took < Duration::from_secs(60),
        _ => false,
    }
}

pub(crate) fn retry_after(headers: &ureq::http::HeaderMap) -> Option<Duration> {
    let v = headers.get("retry-after")?.to_str().ok()?;
    v.trim().parse().ok().map(Duration::from_secs)
}

/// Doubles each time, varied by a quarter so parallel agents spread out.
pub(crate) fn backoff(base: Duration, retry: u32) -> Duration {
    base.mul_f64(f64::from(1u32 << retry.min(5)) * (0.75 + 0.5 * fastrand::f64()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_only_from_refused_parameters() {
        let mut c = Compat::default();
        let msg = r#"{"error":{"message":"Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.","param":"max_tokens"}}"#;
        assert_eq!(c.adapt(500, msg), None);
        assert!(c.adapt(400, msg).is_some());
        assert_eq!(c.max_tokens_field(), "max_completion_tokens");
        assert_eq!(c.adapt(400, msg), None, "only once");
        assert_eq!(
            c.adapt(400, "temperature must be between 0 and 2"),
            None,
            "a bad value is the user's to fix"
        );
        assert_eq!(c.adapt(400, "unsupported: seed_images"), None);
        let t =
            "Unsupported value: 'temperature' does not support 0 with this model. Only 1 works.";
        assert!(c.adapt(400, t).is_some() && c.no_temperature);
        assert!(c.adapt(422, "Unknown parameter: `seed`").is_some() && c.no_seed);
    }

    #[test]
    fn temporary_failures() {
        let http = |status, detail: &str| ProviderError::Http {
            status,
            detail: detail.into(),
        };
        let now = Duration::from_secs(1);
        for s in [408, 429, 502, 503, 504, 529] {
            assert!(is_temporary(&http(s, "busy"), true, now), "{s}");
        }
        for s in [400, 401, 402, 404, 500] {
            assert!(!is_temporary(&http(s, "busy"), false, now), "{s}");
        }
        assert!(!is_temporary(&http(429, "insufficient_quota"), false, now));
        let lost = ProviderError::Connection("reset".into());
        assert!(is_temporary(&lost, false, now));
        assert!(!is_temporary(&lost, true, now));
        assert!(!is_temporary(&lost, false, Duration::from_secs(600)));
    }

    #[test]
    fn openrouter_and_claude_are_recognised() {
        assert!(is_openrouter("https://openrouter.ai/api/v1"));
        assert!(!is_openrouter("https://openrouter.ai.evil.example/v1"));
        assert!(is_claude("anthropic/claude-opus-5.6") && is_claude("~anthropic/claude"));
        assert!(!is_claude("openai/gpt-6") && !is_claude("claude-local.gguf"));
        assert_eq!(parse_effort(" High ").unwrap(), "high");
        assert!(parse_effort("hard").is_err());
    }
}
