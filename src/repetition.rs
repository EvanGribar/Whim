//! Deterministic detection of degenerate repetition in streamed model output.
//!
//! Small local models (and occasionally hosted ones) sometimes fall into a loop
//! and emit the same block of text until they hit `max_tokens`. That burns the
//! whole output budget, minutes of CPU time on a laptop, and leaves an answer
//! that is mostly garbage. This module spots that early so the stream can be
//! closed.
//!
//! The check is exact and cheap: the newest bytes of the stream must be a run
//! of one block repeated back to back, at least [`MIN_REPEATS`] times and at
//! least [`MIN_SPAN`] bytes in total. The smallest period of every suffix is
//! found with the KMP prefix function over the reversed tail window, which is
//! linear in the window size; the check runs every [`CHECK_EVERY`] bytes.
//! Near-repetition (a counter that increments each time, for example) is
//! deliberately not detected: false positives would cut off legitimate output.

/// Bytes of recent output examined.
pub const WINDOW: usize = 4096;
/// Minimum total length of the repeated run.
pub const MIN_SPAN: usize = 1536;
/// Minimum number of back-to-back copies of the block.
pub const MIN_REPEATS: usize = 4;
/// Run the check after this many new bytes.
pub const CHECK_EVERY: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loop {
    /// Length in bytes of the repeated block.
    pub period: usize,
    /// Length in bytes of the whole repeated run at the end of the text.
    pub span: usize,
}

impl Loop {
    pub fn repeats(&self) -> usize {
        self.span / self.period.max(1)
    }

    pub fn describe(&self) -> String {
        format!(
            "model output repeated a {}-byte block {} times",
            self.period,
            self.repeats()
        )
    }
}

/// Find a qualifying repeated run at the very end of `text` (only the last
/// [`WINDOW`] bytes are examined).
pub fn find_loop(text: &[u8]) -> Option<Loop> {
    let start = text.len().saturating_sub(WINDOW);
    let rev: Vec<u8> = text[start..].iter().rev().copied().collect();
    let n = rev.len();
    if n < MIN_SPAN {
        return None;
    }
    // pi[i] = length of the longest proper prefix of rev[..=i] that is also its suffix.
    let mut pi = vec![0usize; n];
    for i in 1..n {
        let mut k = pi[i - 1];
        while k > 0 && rev[i] != rev[k] {
            k = pi[k - 1];
        }
        if rev[i] == rev[k] {
            k += 1;
        }
        pi[i] = k;
    }
    // rev[..len] has smallest period len - pi[len-1]; a prefix of the reversed
    // tail is a suffix of the text. Keep the longest qualifying run.
    let mut best: Option<Loop> = None;
    for len in MIN_SPAN..=n {
        let period = len - pi[len - 1];
        if len / period >= MIN_REPEATS {
            best = Some(Loop { period, span: len });
        }
    }
    best
}

/// Incremental detector for one stream of text.
#[derive(Debug, Default)]
pub struct RepetitionDetector {
    tail: Vec<u8>,
    since_check: usize,
    hit: Option<Loop>,
}

impl RepetitionDetector {
    /// Add streamed text. Returns the loop once one is found (and keeps
    /// returning it).
    pub fn push(&mut self, s: &str) -> Option<Loop> {
        if self.hit.is_some() || s.is_empty() {
            return self.hit;
        }
        self.tail.extend_from_slice(s.as_bytes());
        if self.tail.len() > 2 * WINDOW {
            let cut = self.tail.len() - WINDOW;
            self.tail.drain(..cut);
        }
        self.since_check += s.len();
        if self.since_check >= CHECK_EVERY {
            self.since_check = 0;
            self.hit = find_loop(&self.tail);
        }
        self.hit
    }

    pub fn hit(&self) -> Option<Loop> {
        self.hit
    }
}

/// Keep the text up to and including the first copy of a trailing loop, so a
/// stopped answer is readable. Returns `text` unchanged when no loop is found.
pub fn collapse(text: &str) -> String {
    match find_loop(text.as_bytes()) {
        Some(l) => {
            // Copies are counted back from the end of the text, so this keeps
            // everything before the run plus exactly one copy.
            let keep = text.len() - (l.repeats() - 1) * l.period;
            let keep = crate::text::floor_boundary(text, keep);
            text[..keep].to_string()
        }
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_paragraph_loop_and_collapses_it() {
        let intro = "Let me check the test output again.\n";
        let para = "I need to verify the function handles empty input. Let me re-read the code once more.\n";
        let text = format!("{intro}{}", para.repeat(30));
        let l = find_loop(text.as_bytes()).unwrap();
        assert_eq!(l.period, para.len());
        assert!(l.repeats() >= MIN_REPEATS);
        assert_eq!(collapse(&text), format!("{intro}{para}"));
    }

    #[test]
    fn detects_single_char_and_whitespace_runs() {
        assert!(find_loop(" ".repeat(2000).as_bytes()).is_some());
        assert!(find_loop(format!("ok{}", "!".repeat(1600)).as_bytes()).is_some());
    }

    #[test]
    fn ignores_short_runs_varied_text_and_counters() {
        // Too short in total.
        assert!(find_loop("abc\n".repeat(100).as_bytes()).is_none());
        // Long but too few copies of a big block.
        let block: String = (0..700)
            .map(|i| (b'a' + (i % 26) as u8) as char)
            .collect::<String>()
            + "\n";
        assert!(find_loop(block.repeat(3).as_bytes()).is_none());
        // Near-repetition with an incrementing counter is not flagged.
        let counted: String = (0..200)
            .map(|i| format!("assert f({i}) == {i}\n"))
            .collect();
        assert!(find_loop(counted.as_bytes()).is_none());
        // A loop earlier in the text, followed by fresh text, does not count.
        let text = format!(
            "{}and then a different, normal ending of the answer.",
            "x".repeat(3000)
        );
        assert!(find_loop(text.as_bytes()).is_none());
        assert_eq!(collapse("plain answer"), "plain answer");
    }

    #[test]
    fn incremental_detector_fires_while_streaming() {
        let mut d = RepetitionDetector::default();
        assert!(d.push("Here is my plan.\n").is_none());
        let line = "Wait, I should double-check that.\n";
        let mut fired_at = None;
        for i in 0..200 {
            if d.push(line).is_some() {
                fired_at = Some(i);
                break;
            }
        }
        let i = fired_at.expect("loop not detected");
        // Detected soon after the run reaches MIN_SPAN, well before 200 copies.
        assert!(
            i * line.len() < MIN_SPAN + 2 * CHECK_EVERY + line.len(),
            "{i}"
        );
        assert_eq!(d.hit().unwrap().period, line.len());
    }

    #[test]
    fn multibyte_text_collapses_on_a_char_boundary() {
        let text = format!("начало {}", "ошибка повтор ".repeat(80));
        let c = collapse(&text);
        assert!(c.starts_with("начало ") && c.len() < text.len());
    }
}
