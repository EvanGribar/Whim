//! Answer-format check: when a task explicitly asks for only a value ("return
//! only the endpoint", "reply with just the number, no explanation"), small
//! models often answer with a correct explanation around the value instead.
//!
//! Both checks here are deterministic word heuristics, kept narrow on purpose:
//! a false positive costs one extra short model turn, never a changed answer
//! that the model did not write itself.

/// Verbs that, in imperative position, describe the reply itself.
const ANSWER_VERBS: &[&str] = &[
    "answer", "give", "output", "print", "reply", "report", "respond", "return", "say", "state",
];

/// Words that may sit between a clause boundary and an imperative verb.
const LEAD_INS: &[&str] = &["please", "so", "finally", "now"];

/// A restriction word that makes the reply exact ("only", "just").
const RESTRICTORS: &[&str] = &["only", "just", "solely"];

#[derive(Debug, PartialEq)]
enum Tok {
    Word(String),
    Boundary,
}

fn tokens(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<Tok>| {
        if !word.is_empty() {
            out.push(Tok::Word(std::mem::take(word)));
        }
    };
    for c in text.chars() {
        if c.is_alphanumeric() || c == '\'' || c == '_' || c == '-' {
            word.extend(c.to_lowercase());
        } else {
            flush(&mut word, &mut out);
            if matches!(c, '.' | ',' | ':' | ';' | '!' | '?' | '\n' | '(' | ')') {
                out.push(Tok::Boundary);
            }
        }
    }
    flush(&mut word, &mut out);
    out
}

fn word(toks: &[Tok], i: usize) -> Option<&str> {
    match toks.get(i) {
        Some(Tok::Word(w)) => Some(w.as_str()),
        _ => None,
    }
}

/// True when the word at `i` starts an imperative clause: it follows a clause
/// boundary (or the start of the text), optionally after lead-ins like "please",
/// or it is coordinated with an earlier instruction ("... and then answer").
fn imperative_at(toks: &[Tok], i: usize) -> bool {
    let mut j = i;
    loop {
        if j == 0 {
            return true;
        }
        match &toks[j - 1] {
            Tok::Boundary => return true,
            Tok::Word(w) if w == "and" || w == "then" => return true,
            Tok::Word(w) if LEAD_INS.contains(&w.as_str()) => j -= 1,
            Tok::Word(_) => return false,
        }
    }
}

/// The words of the clause around index `i` (between boundaries).
fn clause(toks: &[Tok], i: usize) -> Vec<&str> {
    let start = toks[..i]
        .iter()
        .rposition(|t| *t == Tok::Boundary)
        .map_or(0, |p| p + 1);
    let end = toks[i..]
        .iter()
        .position(|t| *t == Tok::Boundary)
        .map_or(toks.len(), |p| i + p);
    toks[start..end]
        .iter()
        .filter_map(|t| match t {
            Tok::Word(w) => Some(w.as_str()),
            Tok::Boundary => None,
        })
        .collect()
}

fn has_seq(words: &[&str], seq: &[&str]) -> bool {
    words.windows(seq.len()).any(|w| w == seq)
}

/// Does the task explicitly ask for a bare reply (only the value, no explanation)?
///
/// Matches an answer verb in imperative position together with "only"/"just"
/// in the same clause ("Return only the endpoint", "Only reply with the number",
/// "Answer with the path only", "Reply with the value and nothing else"), or an
/// explicit "no explanation" / "no other text". A verb in a description of code
/// ("make the function return only even numbers") is not imperative and does
/// not match.
pub fn requests_bare_answer(task: &str) -> bool {
    let toks = tokens(task);
    let all: Vec<&str> = toks
        .iter()
        .filter_map(|t| match t {
            Tok::Word(w) => Some(w.as_str()),
            Tok::Boundary => None,
        })
        .collect();
    for seq in [
        &["no", "explanation"][..],
        &["no", "explanations"],
        &["without", "explanation"],
        &["without", "any", "explanation"],
        &["without", "explanations"],
        &["no", "other", "text"],
        &["no", "extra", "text"],
        &["no", "additional", "text"],
    ] {
        if has_seq(&all, seq) {
            return true;
        }
    }
    for i in 0..toks.len() {
        let Some(w) = word(&toks, i) else { continue };
        if !ANSWER_VERBS.contains(&w) {
            continue;
        }
        // "Only return ...", "Just reply ..."
        if i > 0
            && word(&toks, i - 1).is_some_and(|p| RESTRICTORS.contains(&p))
            && imperative_at(&toks, i - 1)
        {
            return true;
        }
        if !imperative_at(&toks, i) {
            continue;
        }
        let words = clause(&toks, i);
        if words.iter().any(|w| RESTRICTORS.contains(w)) || has_seq(&words, &["nothing", "else"]) {
            return true;
        }
    }
    false
}

/// Does `answer` look like more than a bare value? More than one non-empty line,
/// more than a few words, or Markdown bold around the value.
pub fn looks_explained(answer: &str) -> bool {
    let a = answer.trim();
    if a.is_empty() {
        return false;
    }
    let lines = a.lines().filter(|l| !l.trim().is_empty()).count();
    lines > 1 || a.split_whitespace().count() > 6 || a.contains("**")
}

/// The one follow-up message sent when a bare answer was requested but the
/// reply looks explained.
pub const REFORMAT_PROMPT: &str = "[whim] The task asked for only the result, with no explanation. \
Reply again with exactly what was asked and nothing else: no explanation, no surrounding sentence, \
no Markdown. If your previous reply already is exactly that, repeat it unchanged. Do not call tools.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_bare_answer_requests() {
        for t in [
            "Which endpoint does the app use in prod? Return only the host:port.",
            "Find the config value. Return only the value.",
            "Only reply with the number.",
            "Read the logs and then answer with just the error code",
            "Answer with the path only.",
            "Reply with the function name and nothing else.",
            "What is the version? Give the version string, no explanation.",
            "Print the count without any explanation",
            "Look at src/ and respond with only the file name",
        ] {
            assert!(requests_bare_answer(t), "should match: {t}");
        }
    }

    #[test]
    fn ignores_ordinary_tasks_and_code_descriptions() {
        for t in [
            "The tests are failing. Fix the bug in the source, not the tests.",
            "Make the function return only even numbers, and run pytest.",
            "Change filter() so it returns only active users.",
            "Only edit src/lib.rs. Run cargo test and report the result.",
            "Fix the bug and change nothing else.",
            "Add --top N: implement top_words, wire it into cli.py, add tests.",
            "It should just work after the fix; explain what you changed.",
        ] {
            assert!(!requests_bare_answer(t), "should not match: {t}");
        }
    }

    #[test]
    fn explained_answers() {
        assert!(!looks_explained("api.prod.internal:8443"));
        assert!(!looks_explained("  42\n"));
        assert!(!looks_explained("`parse_duration`"));
        assert!(looks_explained(
            "The effective endpoint is api.prod.internal:8443 because env/prod.json overrides it."
        ));
        assert!(looks_explained("Endpoint:\n\napi.prod.internal:8443"));
        assert!(looks_explained("**api.prod.internal:8443**"));
        assert!(!looks_explained(""));
    }
}
