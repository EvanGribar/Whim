//! A string wrapper for credentials that never prints its value.

use std::fmt;

/// An API key or other credential. `Debug` and `Display` are redacted so the
/// value cannot leak through logging, panics or `{:?}` formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The raw value, for the one place that must send it (the HTTP header).
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_formats_value() {
        let s = Secret::new("sk-live-abcdef123456");
        assert!(!format!("{s:?} {s} {:?}", Some(s.clone())).contains("abcdef"));
        assert_eq!(s.expose(), "sk-live-abcdef123456");
    }
}
