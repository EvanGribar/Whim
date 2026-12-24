//! Differences between OpenAI-compatible services: which parameters a model
//! accepts, which failures are temporary, and how extras such as images and
//! reasoning effort are written.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    /// The model's largest reply, once it has refused a bigger request.
    pub max_output: Option<u32>,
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
        if self.max_output.is_none()
            && (names(&d, "max_tokens") || names(&d, "max_completion_tokens"))
            && let Some(n) = output_cap(&d)
        {
            self.max_output = Some(n);
            return Some("the model allows a smaller reply than requested; lowering the limit");
        }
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

/// The number in "supports at most N completion tokens" or "less than or equal
/// to N". A prompt that does not fit the window is worded differently.
fn output_cap(detail: &str) -> Option<u32> {
    let number = |s: &str| {
        let digits: String = s
            .trim_start_matches([' ', '`', '\''])
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse::<u32>().ok().filter(|n| *n > 0)
    };
    if detail.contains("completion tokens")
        && let Some((_, rest)) = detail.split_once("at most")
    {
        return number(rest);
    }
    detail
        .split_once("less than or equal to")
        .and_then(|(_, rest)| number(rest))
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
            ![
                "insufficient_quota",
                "billing",
                "credits",
                "usage_limit_exceeded",
            ]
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

/// Whether an error means the model takes no images, or not these. A server
/// that is only busy may still accept them later.
pub(crate) fn refuses_images(status: u16, detail: &str) -> bool {
    let d = detail.to_ascii_lowercase();
    d.contains("image")
        && match status {
            400 | 404 | 413 | 415 | 422 => true,
            // llama.cpp reports a model without vision this way.
            500 => d.contains("support"),
            _ => false,
        }
}

pub(crate) fn retry_after(headers: &ureq::http::HeaderMap) -> Option<Duration> {
    let v = headers.get("retry-after")?.to_str().ok()?.trim();
    if let Ok(secs) = v.parse() {
        return Some(Duration::from_secs(secs));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(Duration::from_secs(http_date(v)?).saturating_sub(now))
}

/// Seconds since 1970 of a date such as "Sun, 06 Nov 1994 08:49:37 GMT".
fn http_date(v: &str) -> Option<u64> {
    const MONTHS: &str = "JanFebMarAprMayJunJulAugSepOctNovDec";
    let mut parts = v.strip_suffix(" GMT")?.split_once(", ")?.1.split(' ');
    let mut next = || parts.next();
    let day: u64 = next()?.parse().ok()?;
    let name = next()?;
    let month = MONTHS
        .find(name)
        .filter(|i| name.len() == 3 && i % 3 == 0)? as u64
        / 3;
    let year: u64 = next()?.parse().ok()?;
    let mut time = next()?.split(':').map(|n| n.parse::<u64>().ok());
    let (h, m, s) = (time.next()??, time.next()??, time.next()??);
    if !(1970..=9999).contains(&year) || !(1..=31).contains(&day) || h > 23 || m > 59 || s > 60 {
        return None;
    }
    // Counted in years that start in March, so a leap day comes last.
    let (y, mp) = if month < 2 {
        (year - 1, month + 10)
    } else {
        (year, month - 2)
    };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * mp + 2) / 5 + day - 1 - 719_468;
    Some(days * 86_400 + h * 3_600 + m * 60 + s)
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
    fn retry_after_takes_seconds_and_dates() {
        assert_eq!(
            http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            http_date("Tue, 29 Feb 2000 12:00:00 GMT"),
            Some(951_825_600)
        );
        for bad in [
            "",
            "soon",
            "Sun, 06 anF 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 GMT",
        ] {
            assert_eq!(http_date(bad), None, "{bad}");
        }
        let wait = |v: &str| {
            let mut h = ureq::http::HeaderMap::new();
            h.insert("retry-after", v.parse().unwrap());
            retry_after(&h)
        };
        assert_eq!(wait("7"), Some(Duration::from_secs(7)));
        assert_eq!(wait("Sun, 06 Nov 1994 08:49:37 GMT"), Some(Duration::ZERO));
        assert!(wait("Fri, 31 Dec 9999 23:59:59 GMT").unwrap() > MAX_RETRY_AFTER);
    }

    #[test]
    fn only_a_refusal_is_about_the_image() {
        assert!(refuses_images(
            404,
            "No endpoints found that support image input"
        ));
        assert!(refuses_images(500, "image input is not supported"));
        assert!(!refuses_images(
            503,
            "image service temporarily unavailable"
        ));
        assert!(!refuses_images(429, "too many image requests"));
        assert!(!refuses_images(400, "context too long"));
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

    #[test]
    fn lowers_the_reply_limit_to_what_the_model_allows() {
        let mut c = Compat::default();
        let openai = "max_tokens is too large: 8192. This model supports at most 4096 completion tokens, whereas you provided 8192.";
        assert!(c.adapt(400, openai).is_some());
        assert_eq!(c.max_output, Some(4096));
        let mut c = Compat::default();
        assert!(
            c.adapt(400, "`max_tokens` must be less than or equal to `2048`")
                .is_some()
        );
        assert_eq!(c.max_output, Some(2048));
        // A prompt that does not fit is compacted instead.
        let mut c = Compat::default();
        let overflow =
            "max_tokens is too large: 8192. This model's maximum context length is 4096 tokens";
        assert!(c.adapt(400, overflow).is_none());
    }
}
