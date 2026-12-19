//! Small string helpers that respect UTF-8 boundaries.

/// Largest index <= `i` that is a char boundary of `s`.
pub fn floor_boundary(s: &str, i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    let mut i = i;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Smallest index >= `i` that is a char boundary of `s`.
pub fn ceil_boundary(s: &str, i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    let mut i = i;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// First `max` bytes of `s` (on a char boundary).
pub fn head(s: &str, max: usize) -> &str {
    &s[..floor_boundary(s, max)]
}

/// Last `max` bytes of `s` (on a char boundary).
pub fn tail(s: &str, max: usize) -> &str {
    &s[ceil_boundary(s, s.len().saturating_sub(max))..]
}

/// Clip a single display line to `max` bytes with an ellipsis.
pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}...", head(s, max.saturating_sub(3)))
    }
}

/// Dice coefficient over character bigrams; 1.0 for identical strings.
pub fn bigram_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let ab: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    if ab.len() < 2 || bb.len() < 2 {
        return 0.0;
    }
    let mut grams: std::collections::HashMap<(char, char), i32> = std::collections::HashMap::new();
    for w in ab.windows(2) {
        *grams.entry((w[0], w[1])).or_default() += 1;
    }
    let mut hits = 0;
    for w in bb.windows(2) {
        if let Some(c) = grams.get_mut(&(w[0], w[1])) {
            if *c > 0 {
                *c -= 1;
                hits += 1;
            }
        }
    }
    (2.0 * hits as f64) / ((ab.len() - 1 + bb.len() - 1) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_and_clip() {
        let s = "héllo";
        assert_eq!(head(s, 2), "h");
        assert_eq!(tail(s, 4), "llo");
        assert_eq!(clip("abcdefgh", 6), "abc...");
        assert!(bigram_similarity("print('hello')", "print('hi')") > 0.5);
        assert!(bigram_similarity("abc", "xyz") < 0.1);
    }
}
