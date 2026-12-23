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
    Sentence,
    Comma,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '\'' || c == '_' || c == '-'
}

fn tokens(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<Tok>| {
        if !word.is_empty() {
            out.push(Tok::Word(std::mem::take(word)));
        }
    };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if is_word_char(c) {
            word.extend(c.to_lowercase());
        } else {
            let had_word = !word.is_empty();
            flush(&mut word, &mut out);
            match c {
                '.' | ';' | '!' | '?' | '\n' => out.push(Tok::Sentence),
                ':' => {
                    let inline = had_word && chars.peek().copied().is_some_and(is_word_char);
                    if !inline {
                        out.push(Tok::Sentence);
                    }
                }
                ',' => out.push(Tok::Comma),
                _ => {}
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
            Tok::Sentence | Tok::Comma => return true,
            Tok::Word(w) if w == "and" || w == "then" => return true,
            Tok::Word(w) if LEAD_INS.contains(&w.as_str()) => j -= 1,
            Tok::Word(_) => return false,
        }
    }
}

/// The words from index `i` up to the next sentence boundary, or the next comma
/// unless `past_commas` is set.
fn clause(toks: &[Tok], i: usize, past_commas: bool) -> Vec<&str> {
    let end = toks[i..]
        .iter()
        .position(|t| *t == Tok::Sentence || (*t == Tok::Comma && !past_commas))
        .map_or(toks.len(), |p| i + p);
    toks[i..end]
        .iter()
        .filter_map(|t| match t {
            Tok::Word(w) => Some(w.as_str()),
            Tok::Sentence | Tok::Comma => None,
        })
        .collect()
}

fn has_restrictor(words: &[&str]) -> bool {
    words.iter().enumerate().any(|(idx, w)| {
        if !RESTRICTORS.contains(w) {
            return false;
        }
        if *w == "only" && matches!(words.get(idx + 1).copied(), Some("if" | "when")) {
            return false;
        }
        true
    })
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
            Tok::Sentence | Tok::Comma => None,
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
        // "only" after a comma belongs to another instruction ("return a list,
        // but only edit utils.py"); "nothing else" still refers to the reply.
        if has_restrictor(&clause(&toks, i, false))
            || has_seq(&clause(&toks, i, true), &["nothing", "else"])
        {
            return true;
        }
    }
    false
}

/// Does `answer` look like more than a bare value? More than one non-empty line,
/// more than a few words, Markdown bold around the value, or a short single-line
/// prose wrapper around a value.
pub fn looks_explained(answer: &str) -> bool {
    let a = answer.trim();
    if a.is_empty() {
        return false;
    }
    let lines = a.lines().filter(|l| !l.trim().is_empty()).count();
    let words: Vec<&str> = a.split_whitespace().collect();
    if lines > 1 || words.len() > 6 || a.contains("**") {
        return true;
    }
    if words.len() >= 2 {
        let first = words[0];
        if first.ends_with(':') {
            return true;
        }
        if a.ends_with(['.', '!', '?']) {
            return true;
        }
        let first_lc = first.to_ascii_lowercase();
        if matches!(
            first_lc.as_str(),
            "the" | "it" | "this" | "that" | "there" | "here"
        ) {
            return true;
        }
        if words.iter().any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "is" | "are" | "was" | "were"
            )
        }) {
            return true;
        }
    }
    false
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
        // Bare single- and multi-word values stay unflagged.
        assert!(!looks_explained("ledger.py:apply_fee"));
        assert!(!looks_explained("/v1/legacy-auth -> /v2/token"));
        assert!(!looks_explained("1200/min"));
        // Short 2-6 word prose wrappers are flagged.
        assert!(looks_explained("The endpoint is api.prod.internal:8443."));
        assert!(looks_explained("The endpoint is api.prod.internal:8443"));
        assert!(looks_explained("Answer: ledger.py:apply_fee"));
        assert!(looks_explained("Endpoint: api.prod.internal:8443"));
        assert!(looks_explained("Value is 42"));
        assert!(looks_explained("It returns 42"));
        assert!(looks_explained("This points to foo."));
    }

    #[test]
    fn handles_parentheses_conditionals_and_comma_nothing_else() {
        assert!(!requests_bare_answer(
            "Make foo(x) return only even numbers"
        ));
        assert!(!requests_bare_answer(
            "Return True only when the intervals overlap."
        ));
        assert!(!requests_bare_answer(
            "Return False only if the input is empty."
        ));
        assert!(requests_bare_answer("Return host:port, nothing else."));
        assert!(requests_bare_answer(
            "Find the value. Reply with the endpoint, nothing else."
        ));
    }

    #[test]
    fn a_restriction_after_a_comma_is_another_instruction() {
        for t in [
            "Return a sorted list, but only edit utils.py.",
            "Fix parse(), return an error on bad input, and only touch src/parser.rs.",
            "Print the totals, then update the docs, just the README.",
        ] {
            assert!(!requests_bare_answer(t), "{t}");
        }
        assert!(requests_bare_answer("Only return the endpoint."));
    }

    #[test]
    fn stage2_and_real_task_prompts() {
        // 4 exact-answer Stage 2 tasks
        for t in [
            // explore-01
            "Determine the effective production API endpoint (host:port) by following \
             config/base.json and the active environment override referenced by env/active.txt. \
             Return only host:port.",
            // explore-02
            "Trace the call chain starting from app.py:process_order across the repository modules \
             to find which function directly mutates account['balance']. \
             Return only filename:function_name (for example, foo.py:bar).",
            // retrieve-01
            "Search the docs and notes in this repository to find the deprecated authentication route \
             and its exact replacement route. Return only `OLD -> NEW`.",
            // retrieve-02
            "Find the production rate limit for the `pro` tier across the files in policies/. \
             Return only the exact value string (e.g. 500/min).",
        ] {
            assert!(requests_bare_answer(t), "expected bare answer for: {t}");
        }

        // 8 coding/tool Stage 2 tasks + 3 real tasks
        for t in [
            // bugfix-01
            "Fix the bug in paginate.py so page_slice(items, page, page_size) uses 1-based page numbers \
             and returns the correct slice (empty list for out-of-range pages). Edit paginate.py only.",
            // bugfix-02
            "Fix overlaps(a, b) in intervals.py so two half-open intervals [a0, a1) and [b0, b1) \
             return True only when they share a positive-length overlap (touching endpoints must return False).",
            // feature-01
            "Implement flatten_dict(data, sep='.') in dutil.py so nested dicts flatten into \
             single-level keys joined by sep, and empty nested dicts produce no keys. Keep the file importable.",
            // feature-02
            "Update stats.py to support an optional leading flag `--format json` that prints \
             a JSON object with keys count, sum, and avg. Preserve the default text output format.",
            // tool-01
            "Run summarize.py to aggregate data.csv into out.json without modifying data.csv. \
             Confirm completion briefly.",
            // tool-02
            "Query app.db (table invoices: id, customer, cents, status) for paid invoices only, \
             summing cents per customer sorted alphabetically by customer, and write report.csv \
             with header customer,total_cents.",
            // recover-01
            "Run `python3 test_app.py`. Diagnose and fix the failure so `python3 test_app.py` passes.",
            // recover-02
            "Read settings.yaml to get max_workers. If settings.yaml does not exist, read config/default.yaml \
             instead and write only the integer value of max_workers to summary.txt.",
            // real-tasks a_pricing
            "The tests in tests/ are failing (run them with: python3 -m pytest -q). Find the bug, \
             fix it in the source code (not the tests), and confirm the tests pass.",
            // real-tasks b_textstats
            "Add a --top N option to the textstats CLI. Implement top_words(text, n) in textstats/stats.py: \
             it returns a list of (word, count) tuples for the n most common words, compared case-insensitively \
             (words lowercased), sorted by count descending with ties broken alphabetically. In textstats/cli.py, \
             when --top N is given, print one line per word as 'word: count' after the 'words:' line \
             (and after 'lines:' if --lines is also given). Add tests to tests/test_stats.py, and run \
             python3 -m pytest -q to confirm everything passes.",
            // real-tasks c_duration
            "cargo test fails in this Rust crate. Find and fix the bug in src/lib.rs, then run cargo test \
             to confirm the tests pass.",
        ] {
            assert!(
                !requests_bare_answer(t),
                "expected non-bare answer for: {t}"
            );
        }
    }
}
