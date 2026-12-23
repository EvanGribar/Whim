//! Verification-aware completion: did a test command run, and pass, after the
//! agent's last change to the workspace?
//!
//! This is bookkeeping over tool calls the model already made. Whim never runs a
//! command on its own to verify anything. The result is reported next to the
//! model's own answer, never merged into it: a model saying "all tests pass" does
//! not make a task `verified`, and a passing test run does not prove the change
//! is correct, only that the tests the model chose to run passed.
//!
//! Classification is deterministic and deliberately conservative:
//! - `edit` / `write` that succeed are changes.
//! - An `exec` command is split into shell segments. Segments that are known
//!   read-only (`cat`, `ls`, `grep`, `git diff`, ...) are ignored, recognised test
//!   commands are test runs, and anything else may have changed files. For
//!   those, the agent compares a cheap workspace fingerprint (path, size and
//!   modification time of every non-ignored file) from before and after the
//!   command. Only a real difference counts as a change; if the fingerprint
//!   can't be taken (huge tree, slow disk), the command counts as a change.
//! - A test run's exit status decides pass/fail only when nothing after it in
//!   the same command can mask it (`| tail`, `|| true`, `; echo`). Otherwise
//!   Whim reads the runner's own summary line (pytest, cargo, go, unittest,
//!   jest/vitest), and reports `unverified` if it finds none.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;
use std::time::{Duration, Instant, UNIX_EPOCH};

use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::text;
use crate::tools::{ErrorClass, ToolOutput};
use crate::walk::{WalkStats, walk_entries};
use crate::workspace::Workspace;

const FINGERPRINT_MAX_FILES: usize = 20_000;
const FINGERPRINT_DEADLINE: Duration = Duration::from_millis(750);

/// Tool-cache paths that test runs and interpreters write without changing source.
fn is_cache_path(rel: &str) -> bool {
    rel.ends_with(".pyc")
        || rel.split(['/', '\\']).any(|c| {
            matches!(
                c,
                ".pytest_cache" | ".mypy_cache" | ".ruff_cache" | ".tox" | ".nox" | ".coverage"
            )
        })
}

/// Hash of (path, size, mtime) for every non-ignored workspace file, or `None`
/// when the tree is too large or slow to fingerprint.
pub fn workspace_fingerprint(ws: &Workspace) -> Option<u64> {
    let mut h = DefaultHasher::new();
    let mut stats = WalkStats::default();
    let deadline = Instant::now() + FINGERPRINT_DEADLINE;
    walk_entries(
        ws,
        ws.root(),
        FINGERPRINT_MAX_FILES,
        Some(deadline),
        &mut stats,
        |f, entry| {
            if is_cache_path(&f.rel) {
                return true;
            }
            f.rel.hash(&mut h);
            // Windows directory enumeration already returned this metadata.
            // Never reuse a link's metadata for its resolved target.
            let metadata = if cfg!(windows) && !entry.path_is_symlink() {
                entry.metadata().ok()
            } else {
                std::fs::metadata(&f.real).ok()
            };
            if let Some(m) = metadata {
                m.len().hash(&mut h);
                if let Ok(t) = m.modified() {
                    t.duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .hash(&mut h);
                }
            }
            true
        },
    );
    (!stats.truncated).then(|| h.finish())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    /// The last test run after the last change passed.
    Verified,
    /// Files changed, but no usable test run happened after the last change.
    Unverified,
    /// The last test run after the last change failed or timed out.
    Failed,
    /// No change and no test run in this task: nothing to verify.
    NoChanges,
}

impl VerificationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unverified => "unverified",
            Self::Failed => "failed",
            Self::NoChanges => "no_changes",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Verification {
    pub status: VerificationStatus,
    /// One plain sentence explaining the status.
    pub reason: String,
    /// The command whose result decided the status, when one did.
    pub test_command: Option<String>,
    pub exit_code: Option<i32>,
    /// Number of tool calls that changed (or may have changed) files.
    pub changes: u32,
    /// Number of test runs seen in the task, before or after the last change.
    pub test_runs: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Passed,
    Failed,
    TimedOut,
    NoTests,
    /// Ran, but the result can't be read (masked exit status, no summary line).
    Unknown,
}

#[derive(Debug, Clone)]
struct TestRun {
    cmd: String,
    exit_code: Option<i32>,
    outcome: Outcome,
    /// The user's own check (`--until`), run by Whim. Its exit status decides.
    check: bool,
}

/// Tracks changes and test runs for one task.
#[derive(Debug, Default)]
pub struct VerificationTracker {
    extra_test_prefixes: Vec<String>,
    changes: u32,
    test_runs: u32,
    last_change_desc: Option<String>,
    /// Latest test run since the latest change (None if none since).
    last_test: Option<TestRun>,
}

impl VerificationTracker {
    /// `extra_test_prefixes` are user-configured commands (such as `just test`)
    /// that count as test runs in addition to the built-in list.
    pub fn new(extra_test_prefixes: Vec<String>) -> Self {
        Self {
            extra_test_prefixes: extra_test_prefixes
                .into_iter()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect(),
            ..Default::default()
        }
    }

    /// Start a new task, keeping configuration.
    pub fn reset(&mut self) {
        *self = Self::new(std::mem::take(&mut self.extra_test_prefixes));
    }

    fn change(&mut self, desc: String) {
        self.changes += 1;
        self.last_change_desc = Some(desc);
        self.last_test = None;
    }

    /// Files changed while a background command was running and no tool call
    /// accounts for it.
    pub fn background_change(&mut self) {
        self.change("a background command, or something else outside Whim's tools".into());
    }

    /// A background command was running, and the workspace is too large to tell
    /// whether it changed files: a test result can't be relied on.
    pub fn background_unknown(&mut self) {
        if self.last_test.is_some() {
            self.change(
                "a background command may have changed files; the workspace is too large to compare"
                    .into(),
            );
        }
    }

    /// Changes recorded so far in this task.
    pub fn changes(&self) -> u32 {
        self.changes
    }

    /// Whether an `exec` command contains a segment that might change files, so
    /// the caller should fingerprint the workspace around it.
    pub fn exec_may_change(&self, cmd: &str) -> bool {
        split_segments(cmd)
            .iter()
            .any(|(s, _)| classify(s, &self.extra_test_prefixes) == Kind::Other)
    }

    /// Record one executed tool call. `fs_changed` is the fingerprint comparison
    /// for an `exec` (None when not taken); edits and writes ignore it.
    pub fn record(&mut self, tool: &str, args: &Value, out: &ToolOutput, fs_changed: Option<bool>) {
        match tool {
            "edit" | "write" => {
                if out.ok && out.mutated {
                    let path = args.get("path").and_then(Value::as_str).unwrap_or("?");
                    self.change(format!("{tool} {path}"));
                }
            }
            "exec" => self.record_exec(args, out, fs_changed),
            // External tools (MCP): a change only when the workspace fingerprint
            // moved, or could not be taken for a local server.
            t if (t.starts_with("mcp__") || matches!(t, "load_tools" | "navigate"))
                && fs_changed == Some(true) =>
            {
                self.change(format!("{t} (workspace files changed)"));
            }
            _ => {}
        }
    }

    fn record_exec(&mut self, args: &Value, out: &ToolOutput, fs_changed: Option<bool>) {
        // Commands refused or never started (permission, bad args) did nothing.
        if out.exit_code.is_none() {
            return;
        }
        if out.error_class == ErrorClass::Interrupted {
            // An interrupted command may have changed files before it stopped.
            let cmd = args.get("cmd").and_then(Value::as_str).unwrap_or("");
            self.change(format!("exec {}", text::clip(cmd, 80)));
            return;
        }
        let cmd = args.get("cmd").and_then(Value::as_str).unwrap_or("");
        let segs = split_segments(cmd);
        let kinds: Vec<Kind> = segs
            .iter()
            .map(|(s, _)| match classify(s, &self.extra_test_prefixes) {
                // The workspace is byte-for-byte as before: nothing was changed.
                Kind::Other if fs_changed == Some(false) => Kind::ReadOnly,
                k => k,
            })
            .collect();
        let Some(last_test_idx) = kinds.iter().rposition(|k| *k == Kind::Test) else {
            if kinds.contains(&Kind::Other) {
                self.change(format!("exec {}", text::clip(cmd, 80)));
            }
            return;
        };
        // A change after the test in the same command invalidates it.
        if kinds[last_test_idx + 1..].contains(&Kind::Other) {
            self.test_runs += 1;
            self.change(format!("exec {}", text::clip(cmd, 80)));
            return;
        }
        if kinds[..last_test_idx].contains(&Kind::Other) {
            self.change(format!("exec {}", text::clip(cmd, 80)));
        }
        // Exit status belongs to the tests only if the command ends with a test
        // segment, is not short-circuited by a preceding `||`, and every test
        // segment is followed only by `&&`.
        let exit_is_tests = last_test_idx == segs.len() - 1
            && (last_test_idx == 0 || segs[last_test_idx - 1].1 != Sep::Or)
            && segs
                .iter()
                .zip(&kinds)
                .filter(|(_, k)| **k == Kind::Test)
                .all(|((_, sep), _)| matches!(sep, Sep::End | Sep::And));
        let outcome = judge(out, exit_is_tests);
        self.test_runs += 1;
        self.last_test = Some(TestRun {
            cmd: text::clip(cmd, 200),
            exit_code: out.exit_code,
            outcome,
            check: false,
        });
    }

    /// Record a run of the user's check command. Its exit status is the result,
    /// whatever the command is.
    pub fn record_check(&mut self, cmd: &str, out: &ToolOutput) {
        self.test_runs += 1;
        self.last_test = Some(TestRun {
            cmd: text::clip(cmd, 200),
            exit_code: out.exit_code,
            outcome: match out.error_class {
                _ if out.ok => Outcome::Passed,
                ErrorClass::ExecTimeout => Outcome::TimedOut,
                _ => Outcome::Failed,
            },
            check: true,
        });
    }

    pub fn report(&self) -> Verification {
        let base = |status, reason: String| Verification {
            status,
            reason,
            test_command: None,
            exit_code: None,
            changes: self.changes,
            test_runs: self.test_runs,
        };
        match &self.last_test {
            None if self.changes == 0 => base(
                VerificationStatus::NoChanges,
                "no files were changed and no tests were run".into(),
            ),
            None => {
                let last = self.last_change_desc.as_deref().unwrap_or("a change");
                let reason = if self.test_runs == 0 {
                    format!("files changed but no test command ran (last change: {last})")
                } else {
                    format!("no test command ran after the last change ({last})")
                };
                base(VerificationStatus::Unverified, reason)
            }
            Some(t) => {
                let (status, reason) = match t.outcome {
                    Outcome::Passed => (
                        VerificationStatus::Verified,
                        "tests passed after the last change",
                    ),
                    Outcome::Failed => (
                        VerificationStatus::Failed,
                        "the last test run after the last change failed",
                    ),
                    Outcome::TimedOut => (
                        VerificationStatus::Failed,
                        "the last test run after the last change timed out",
                    ),
                    Outcome::NoTests => (
                        VerificationStatus::Unverified,
                        "the test command ran no tests",
                    ),
                    Outcome::Unknown => (
                        VerificationStatus::Unverified,
                        "a test command ran but its result could not be read (exit status masked by a pipe or a later command, and no runner summary found)",
                    ),
                };
                let mut v = base(status, reason.into());
                if t.check {
                    v.reason = match t.outcome {
                        Outcome::Passed => "the check passed after the last change",
                        Outcome::TimedOut => "the check timed out",
                        _ => "the check failed",
                    }
                    .into();
                }
                if self.changes == 0 && status == VerificationStatus::Verified {
                    let what = if t.check { "the check" } else { "tests" };
                    v.reason = format!("no files were changed; {what} passed");
                }
                v.test_command = Some(t.cmd.clone());
                v.exit_code = t.exit_code;
                v
            }
        }
    }
}

// ---------- command classification ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sep {
    And,
    Or,
    Pipe,
    Seq,
    End,
}

/// Split a shell command into segments with the separator that follows each.
/// Quotes are respected; this is not a full shell parser.
fn split_segments(cmd: &str) -> Vec<(String, Sep)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            } else if c == '\\'
                && q == '"'
                && let Some(n) = chars.next()
            {
                cur.push(n);
            }
            continue;
        }
        let sep = match c {
            '\'' | '"' => {
                quote = Some(c);
                cur.push(c);
                continue;
            }
            '\\' => {
                cur.push(c);
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
                continue;
            }
            '&' if chars.peek() == Some(&'&') => {
                chars.next();
                Sep::And
            }
            '|' if chars.peek() == Some(&'|') => {
                chars.next();
                Sep::Or
            }
            // `2>&1`, `&>` are redirections, not separators.
            '&' if cur.ends_with('>') || chars.peek() == Some(&'>') => {
                cur.push(c);
                continue;
            }
            '|' => Sep::Pipe,
            ';' | '\n' | '&' => Sep::Seq,
            _ => {
                cur.push(c);
                continue;
            }
        };
        if !cur.trim().is_empty() {
            out.push((cur.trim().to_string(), sep));
        }
        cur.clear();
    }
    if !cur.trim().is_empty() {
        out.push((cur.trim().to_string(), Sep::End));
    }
    if let Some(last) = out.last_mut() {
        last.1 = Sep::End;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    ReadOnly,
    Test,
    Other,
}

static TEST_CMD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)^(?:
            py\.?test\b
          | python[0-9.]*\s+(?:-\S+\s+)*-m\s+(?:pytest|unittest)\b
          | python[0-9.]*\s+(?:-(?:[^cm\s-]\S*|-\S+)\s+)*\S*test\S*\.py\b
          | cargo\s+(?:\+\S+\s+)?(?:test|nextest)\b
          | go\s+test\b
          | (?:npm|pnpm|yarn|bun)\s+(?:run\s+)?test\b
          | (?:jest|vitest|mocha|ava|tap)\b
          | make\s+(?:\S+\s+)*(?:test|check)\b
          | ctest\b
          | mvn\s+(?:\S+\s+)*(?:test|verify)\b
          | (?:\.[/\\])?gradlew?(?:\.bat)?\s+(?:\S+\s+)*(?:test|check)\b
          | dotnet\s+test\b
          | rspec\b | rake\s+test\b | phpunit\b | tox\b | nox\b
          | deno\s+test\b | mix\s+test\b | swift\s+test\b | zig\s+build\s+test\b
          | (?:sh|bash|zsh)\s+\S*test\S*
          | \.{1,2}[/\\]\S*test\S*
        )",
    )
    .expect("valid regex")
});

/// Flags that make a test runner do nothing (list, compile-only, help).
static NO_RUN_FLAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\s)(?:--no-run|--collect-only|--co|--list|--help|-h|--version)(?:\s|$)")
        .expect("valid regex")
});

/// Output redirection to a file (not `2>&1`, not `/dev/null`, not `NUL`).
static WRITE_REDIRECT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r">>?\s*([^&\s>][^\s]*)").expect("valid regex"));

const READ_ONLY: &[&str] = &[
    "cat",
    "head",
    "tail",
    "less",
    "more",
    "ls",
    "dir",
    "pwd",
    "cd",
    "wc",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "ag",
    "ack",
    "tree",
    "file",
    "stat",
    "diff",
    "cmp",
    "which",
    "where",
    "whereis",
    "type",
    "du",
    "df",
    "uniq",
    "cut",
    "nl",
    "echo",
    "printf",
    "true",
    "false",
    "test",
    "[",
    "findstr",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "date",
    "env",
    "printenv",
    "column",
    "jq",
    "od",
    "xxd",
    "hexdump",
    "sha256sum",
    "md5sum",
    "tr",
];

const GIT_READ_ONLY: &[&str] = &[
    "status",
    "diff",
    "log",
    "show",
    "blame",
    "grep",
    "ls-files",
    "rev-parse",
    "describe",
    "shortlog",
    "cat-file",
];

/// Quote-aware shell word splitter preserving raw token slices.
/// Handles single quotes, double quotes, and backslash escapes.
fn split_shell_words(seg: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut chars = seg.char_indices().peekable();
    while let Some((idx, c)) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if c == '\\' && q == '"' {
                let _ = chars.next();
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                if start.is_none() {
                    start = Some(idx);
                }
                quote = Some(c);
            }
            '\\' => {
                if start.is_none() {
                    start = Some(idx);
                }
                let _ = chars.next();
            }
            c if c.is_whitespace() => {
                if let Some(s) = start.take() {
                    out.push(&seg[s..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if let Some(s) = start {
        out.push(&seg[s..]);
    }
    out
}

fn is_env_assignment(tok: &str) -> bool {
    let Some((name, _)) = tok.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
}

/// Consume wrapper flags starting at `idx`, stopping at `--` (consumed) or the
/// first non-flag token. `value_flags` are options that take a separate next token
/// when not passed as `--flag=value`.
fn skip_wrapper_opts(toks: &[&str], mut idx: usize, value_flags: &[&str]) -> usize {
    while let Some(&tok) = toks.get(idx) {
        if tok == "--" {
            return idx + 1;
        }
        if !tok.starts_with('-') || tok == "-" {
            break;
        }
        idx += 1;
        if !tok.contains('=') && value_flags.contains(&tok) && idx < toks.len() {
            idx += 1;
        }
    }
    idx
}

/// Strip `VAR=value` assignments and wrappers like `time`, `timeout 60`, `uv run --dev`, `npx --yes`.
fn strip_wrappers(seg: &str) -> String {
    let mut toks = split_shell_words(seg);
    while let Some(&first) = toks.first() {
        let n = if is_env_assignment(first) {
            1
        } else {
            match first {
                "env" if toks.len() > 1 => skip_wrapper_opts(
                    &toks,
                    1,
                    &[
                        "-u",
                        "--unset",
                        "-C",
                        "--chdir",
                        "-S",
                        "--split-string",
                        "--default-signal",
                        "--ignore-signal",
                        "--block-signal",
                    ],
                ),
                "time" => skip_wrapper_opts(&toks, 1, &["-f", "--format", "-o", "--output"]),
                "nice" => skip_wrapper_opts(&toks, 1, &["-n", "--adjustment"]),
                "exec" => skip_wrapper_opts(&toks, 1, &["-a"]),
                "command" => skip_wrapper_opts(&toks, 1, &[]),
                "timeout" => {
                    let after_opts =
                        skip_wrapper_opts(&toks, 1, &["-k", "--kill-after", "-s", "--signal"]);
                    // Consume the duration argument if present.
                    if after_opts < toks.len() {
                        after_opts + 1
                    } else {
                        after_opts
                    }
                }
                "npx" | "bunx" => skip_wrapper_opts(
                    &toks,
                    1,
                    &[
                        "-p",
                        "--package",
                        "-c",
                        "--call",
                        "--cache",
                        "--userconfig",
                        "--prefix",
                    ],
                ),
                "bundle" if toks.get(1) == Some(&"exec") => {
                    skip_wrapper_opts(&toks, 2, &["--gemfile"])
                }
                "uv" | "poetry" | "pipenv" | "pdm" | "hatch" | "rye"
                    if toks.get(1) == Some(&"run") =>
                {
                    skip_wrapper_opts(
                        &toks,
                        2,
                        &[
                            "-p",
                            "--python",
                            "--with",
                            "--with-editable",
                            "--with-requirements",
                            "-m",
                            "--module",
                            "--group",
                            "--only-group",
                            "--extra",
                            "--directory",
                            "-C",
                            "--project",
                            "--env-file",
                            "-e",
                            "--env",
                        ],
                    )
                }
                _ => break,
            }
        };
        if n == 0 {
            break;
        }
        toks.drain(..n.min(toks.len()));
    }
    toks.join(" ")
}

/// Build a normalized command view for `TEST_CMD` matching by stripping quotes,
/// leading directory paths (`/` or `\`), and Windows executable suffixes
/// (`.exe`, `.cmd`, `.bat`) from the first token in lowercase.
fn normalize_runner_cmd(s: &str) -> String {
    let words = split_shell_words(s);
    let Some(&first) = words.first() else {
        return String::new();
    };
    let rest = &s[first.len()..];
    let unquoted = first.trim_matches(|c| c == '"' || c == '\'');
    let base = unquoted
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(unquoted)
        .to_ascii_lowercase();
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(&base);
    format!("{stem}{rest}")
}

fn classify(seg: &str, extra: &[String]) -> Kind {
    let s = strip_wrappers(seg);
    let first = s.split_whitespace().next().unwrap_or("");
    let first_lc = first.to_ascii_lowercase();
    let first_lc = first_lc.strip_suffix(".exe").unwrap_or(&first_lc);
    let has_write_redirect = WRITE_REDIRECT.captures_iter(&s).any(|c| {
        let target = c[1].trim_matches(|ch| ch == '"' || ch == '\'');
        !matches!(
            target,
            "/dev/null" | "NUL" | "nul" | "/dev/stderr" | "/dev/stdout"
        )
    });

    let norm = normalize_runner_cmd(&s);
    let is_test = extra.iter().any(|p| s.starts_with(p.as_str()))
        || ((TEST_CMD.is_match(&s) || TEST_CMD.is_match(&norm)) && !NO_RUN_FLAG.is_match(&s));
    if is_test {
        // `pytest > log.txt` is still a test run; the log file is not source.
        return Kind::Test;
    }
    if has_write_redirect {
        return Kind::Other;
    }
    let read_only = match first_lc {
        "git" => s
            .split_whitespace()
            .nth(1)
            .is_some_and(|sub| GIT_READ_ONLY.contains(&sub)),
        "sed" => !s
            .split_whitespace()
            .any(|t| t.starts_with("-i") || t == "--in-place"),
        "find" => !s
            .split_whitespace()
            .any(|t| matches!(t, "-delete" | "-exec" | "-execdir" | "-ok" | "-fprint")),
        "sort" => !s
            .split_whitespace()
            .any(|t| t == "-o" || t.starts_with("--output")),
        "" => true,
        f => READ_ONLY.contains(&f),
    };
    if read_only {
        Kind::ReadOnly
    } else {
        Kind::Other
    }
}

// ---------- outcome ----------

static FAIL_MARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)(?:\b[1-9]\d* (?:failed|errors?)\b|test result: FAILED|^FAILED\b|^FAIL\b|^--- FAIL|^Tests?:.*\b[1-9]\d* failed)",
    )
    .expect("valid regex")
});

static PASS_COUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)(?:\b(\d+) passed\b|^Ran (\d+) tests?\b|^ok\s+\S+\s+(?:[\d.]+s|\(cached\)))")
        .expect("valid regex")
});

static NO_TESTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?mi)(?:no tests ran|collected 0 items|no tests found|^Ran 0 tests\b|\[no test files\])",
    )
    .expect("valid regex")
});

/// Count of tests that ran according to runner summaries, if any summary exists.
fn ran_count(output: &str) -> Option<u64> {
    let mut found = false;
    let mut total = 0u64;
    for c in PASS_COUNT.captures_iter(output) {
        found = true;
        total += c
            .get(1)
            .or_else(|| c.get(2))
            .and_then(|m| m.as_str().parse::<u64>().ok())
            .unwrap_or(1);
    }
    found.then_some(total)
}

fn judge(out: &ToolOutput, exit_is_tests: bool) -> Outcome {
    if out.error_class == ErrorClass::ExecTimeout {
        return Outcome::TimedOut;
    }
    let body = &out.text;
    let failed_mark = FAIL_MARK.is_match(body);
    let ran = ran_count(body);
    let no_tests = NO_TESTS.is_match(body) && !failed_mark && ran.unwrap_or(0) == 0;
    if exit_is_tests {
        if out.exit_code != Some(0) {
            // pytest exits 5 when it collected nothing; that is not a failure.
            return if no_tests {
                Outcome::NoTests
            } else {
                Outcome::Failed
            };
        }
        if no_tests || ran == Some(0) {
            return Outcome::NoTests;
        }
        return Outcome::Passed;
    }
    if failed_mark {
        Outcome::Failed
    } else if no_tests || ran == Some(0) {
        Outcome::NoTests
    } else if ran.is_some() {
        Outcome::Passed
    } else {
        Outcome::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn exec_out(code: i32, body: &str) -> ToolOutput {
        let mut o = if code == 0 {
            ToolOutput::ok(format!("exit 0 (5ms)\n{body}"))
        } else {
            ToolOutput::err(ErrorClass::ExecFail, format!("exit {code} (5ms)\n{body}"))
        };
        o.exit_code = Some(code);
        o.mutated = true;
        o
    }

    fn edit_ok() -> ToolOutput {
        let mut o = ToolOutput::ok("edited");
        o.mutated = true;
        o
    }

    fn run(steps: &[(&str, Value, ToolOutput)]) -> Verification {
        let mut t = VerificationTracker::new(vec![]);
        for (tool, args, out) in steps {
            t.record(tool, args, out, None);
        }
        t.report()
    }

    fn exec(cmd: &str) -> Value {
        json!({ "cmd": cmd })
    }

    #[test]
    fn classifies_commands() {
        let k = |c: &str| classify(c, &[]);
        for c in [
            "pytest -q",
            "python -m pytest tests/",
            "python3 -m unittest discover",
            "cargo test --all",
            "cargo +stable test",
            "go test ./...",
            "npm test",
            "pnpm run test",
            "FOO=1 uv run pytest",
            "timeout 60 cargo test",
            "make test",
            "sh test.sh",
            "./run_tests.sh",
            "dotnet test",
            "bundle exec rspec",
        ] {
            assert_eq!(k(c), Kind::Test, "{c}");
        }
        for c in [
            "cat a.py",
            "ls -la",
            "git diff",
            "grep -n foo src",
            "sed -n 1,20p x",
            "find . -name '*.py'",
            "echo hi",
            "cd sub",
        ] {
            assert_eq!(k(c), Kind::ReadOnly, "{c}");
        }
        for c in [
            "sed -i s/a/b/ x",
            "python fix.py",
            "echo x > a.py",
            "git commit -am x",
            "find . -delete",
            "rm -rf build",
            "cargo test --no-run",
            "pytest --collect-only",
            "cargo build",
        ] {
            assert_ne!(k(c), Kind::Test, "{c}");
        }
        assert_eq!(k("echo x 2>/dev/null"), Kind::ReadOnly);
        assert_eq!(k("cat a 2>&1"), Kind::ReadOnly);
        assert_eq!(k("just test"), Kind::Other);
        assert_eq!(classify("just test", &["just test".into()]), Kind::Test);
    }

    #[test]
    fn splits_segments_with_quotes_and_redirects() {
        let s = split_segments("cd x && pytest -k 'a or b|c' 2>&1 | tail -5; echo done");
        let segs: Vec<_> = s.iter().map(|(c, sep)| (c.as_str(), *sep)).collect();
        assert_eq!(
            segs,
            vec![
                ("cd x", Sep::And),
                ("pytest -k 'a or b|c' 2>&1", Sep::Pipe),
                ("tail -5", Sep::Seq),
                ("echo done", Sep::End),
            ]
        );
    }

    #[test]
    fn no_changes_and_no_tests() {
        let v = run(&[("read", json!({"path": "a"}), ToolOutput::ok("x"))]);
        assert_eq!(v.status, VerificationStatus::NoChanges);
    }

    #[test]
    fn edit_without_tests_is_unverified() {
        let v = run(&[("edit", json!({"path": "a.py"}), edit_ok())]);
        assert_eq!(v.status, VerificationStatus::Unverified);
        assert!(v.reason.contains("edit a.py"), "{}", v.reason);
    }

    #[test]
    fn tests_before_last_edit_do_not_count() {
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            ("exec", exec("pytest -q"), exec_out(0, "3 passed in 0.1s")),
            ("edit", json!({"path": "b.py"}), edit_ok()),
            ("exec", exec("cat b.py"), exec_out(0, "...")),
        ]);
        assert_eq!(v.status, VerificationStatus::Unverified);
        assert!(v.reason.contains("after the last change"));
        assert_eq!((v.changes, v.test_runs), (2, 1));
    }

    #[test]
    fn passing_and_failing_runs() {
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            (
                "exec",
                exec("pytest -q"),
                exec_out(1, "1 failed, 2 passed in 0.1s"),
            ),
        ]);
        assert_eq!(v.status, VerificationStatus::Failed);
        assert_eq!(v.exit_code, Some(1));
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            ("exec", exec("pytest -q"), exec_out(1, "1 failed")),
            ("edit", json!({"path": "a.py"}), edit_ok()),
            (
                "exec",
                exec("cargo test"),
                exec_out(0, "test result: ok. 4 passed; 0 failed"),
            ),
            ("exec", exec("git diff"), exec_out(0, "diff")),
        ]);
        assert_eq!(v.status, VerificationStatus::Verified);
        assert_eq!(v.test_command.as_deref(), Some("cargo test"));
    }

    #[test]
    fn mutating_exec_after_tests_invalidates() {
        let v = run(&[
            ("exec", exec("pytest"), exec_out(0, "2 passed")),
            ("exec", exec("python gen.py"), exec_out(0, "")),
        ]);
        assert_eq!(v.status, VerificationStatus::Unverified);
        let v = run(&[(
            "exec",
            exec("pytest && sed -i s/a/b/ x.py"),
            exec_out(0, "2 passed"),
        )]);
        assert_eq!(v.status, VerificationStatus::Unverified);
        // Change then test in one command: the test counts.
        let v = run(&[(
            "exec",
            exec("sed -i s/a/b/ x.py && pytest"),
            exec_out(0, "2 passed"),
        )]);
        assert_eq!(v.status, VerificationStatus::Verified);
        assert_eq!(v.changes, 1);
    }

    #[test]
    fn masked_exit_status_uses_runner_summary() {
        let piped = "pytest -q 2>&1 | tail -3";
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            (
                "exec",
                exec(piped),
                exec_out(0, "1 failed, 3 passed in 0.2s"),
            ),
        ]);
        assert_eq!(v.status, VerificationStatus::Failed);
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            ("exec", exec(piped), exec_out(0, "4 passed in 0.2s")),
        ]);
        assert_eq!(v.status, VerificationStatus::Verified);
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            ("exec", exec("pytest || true"), exec_out(0, "(no output)")),
        ]);
        assert_eq!(v.status, VerificationStatus::Unverified);
        assert!(v.reason.contains("could not be read"));
    }

    #[test]
    fn no_tests_collected_is_not_verified() {
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            ("exec", exec("pytest"), exec_out(5, "no tests ran in 0.01s")),
        ]);
        assert_eq!(v.status, VerificationStatus::Unverified);
        let v = run(&[
            ("edit", json!({"path": "a.rs"}), edit_ok()),
            (
                "exec",
                exec("cargo test"),
                exec_out(0, "running 0 tests\ntest result: ok. 0 passed; 0 failed"),
            ),
        ]);
        assert_eq!(v.status, VerificationStatus::Unverified);
    }

    #[test]
    fn timeout_fails_and_refused_exec_is_ignored() {
        let mut t = ToolOutput::err(ErrorClass::ExecTimeout, "error: command timed out");
        t.exit_code = Some(-1);
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            ("exec", exec("pytest"), t),
        ]);
        assert_eq!(v.status, VerificationStatus::Failed);
        let denied = ToolOutput::err(ErrorClass::PermissionDenied, "denied");
        let v = run(&[("exec", exec("rm -rf x"), denied)]);
        assert_eq!(v.status, VerificationStatus::NoChanges);
    }

    #[test]
    fn unchanged_fingerprint_clears_possible_change() {
        let mut t = VerificationTracker::new(vec![]);
        t.record("edit", &json!({"path": "a.py"}), &edit_ok(), None);
        t.record("exec", &exec("pytest -q"), &exec_out(0, "3 passed"), None);
        let run_app = exec("echo hi | python3 -m app.cli --top 2");
        assert!(t.exec_may_change("echo hi | python3 -m app.cli --top 2"));
        assert!(!t.exec_may_change("pytest -q 2>&1 | tail -3"));
        t.record("exec", &run_app, &exec_out(0, "hi 1"), Some(false));
        assert_eq!(t.report().status, VerificationStatus::Verified);
        t.record("exec", &run_app, &exec_out(0, "hi 1"), Some(true));
        assert_eq!(t.report().status, VerificationStatus::Unverified);
    }

    #[test]
    fn fingerprint_sees_changes_and_ignores_caches() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        std::fs::write(ws.root().join("a.py"), "x = 1\n").unwrap();
        let before = workspace_fingerprint(&ws).unwrap();
        std::fs::create_dir_all(ws.root().join(".pytest_cache")).unwrap();
        std::fs::write(ws.root().join(".pytest_cache/v"), "1").unwrap();
        std::fs::write(ws.root().join("a.cpython-312.pyc"), "1").unwrap();
        assert_eq!(workspace_fingerprint(&ws), Some(before));
        std::fs::write(ws.root().join("a.py"), "x = 22\n").unwrap();
        assert_ne!(workspace_fingerprint(&ws), Some(before));
        // A same-size change must still be visible on the next traversal.
        let after = workspace_fingerprint(&ws).unwrap();
        let mut file = std::fs::File::create(ws.root().join("a.py")).unwrap();
        std::io::Write::write_all(&mut file, b"x = 33\n").unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000))
            .unwrap();
        drop(file);
        assert_ne!(workspace_fingerprint(&ws), Some(after));
    }

    #[test]
    fn failed_edit_is_not_a_change() {
        let v = run(&[(
            "edit",
            json!({"path": "a.py"}),
            ToolOutput::err(ErrorClass::EditMiss, "no match"),
        )]);
        assert_eq!(v.status, VerificationStatus::NoChanges);
    }

    #[test]
    fn classifies_wrapped_path_qualified_windows_and_python_flag_runners() {
        let k = |c: &str| classify(c, &[]);
        for c in [
            r#"RUSTFLAGS="-D warnings" cargo test"#,
            r#"FOO='a b' BAR=1 pytest -q"#,
            "env -i FOO=1 pytest",
            "timeout -k 5 60 cargo test",
            "uv run --dev pytest",
            "uv run --python 3.12 --with pytest pytest -q",
            "npx --yes vitest",
            "bunx --bun vitest run",
            "bundle exec --gemfile Gemfile.test rspec",
            ".venv/bin/pytest",
            "./node_modules/.bin/jest",
            r#"".venv/bin/pytest" -q"#,
            "python.exe -m pytest",
            r".\node_modules\.bin\jest.cmd",
            r".\run_tests.bat",
            "python3 -B test_app.py",
            "python3 -u -B tests/test_app.py",
            "python.exe -B test_app.py",
        ] {
            assert_eq!(k(c), Kind::Test, "expected Test for: {c}");
        }
        // Exclusions: -c and -m (non-test module) must not match Python test script rule,
        // and path-qualified binaries must not become ReadOnly.
        for c in [
            r#"python3 -c "import test_app.py""#,
            "python3 -m app test_data.py",
            "python3 -B -m app test_data.py",
            "/tmp/cat a.py",
        ] {
            assert_eq!(k(c), Kind::Other, "expected Other for: {c}");
        }
    }

    #[test]
    fn cached_go_test_output_is_recognized_and_fail_takes_precedence() {
        // Multi-package Go test with [no test files] and (cached)
        let v = run(&[
            ("edit", json!({"path": "pkg/a.go"}), edit_ok()),
            (
                "exec",
                exec("go test ./..."),
                exec_out(
                    0,
                    "?   \texample.com/cmd\t[no test files]\nok  \texample.com/pkg\t(cached)",
                ),
            ),
        ]);
        assert_eq!(v.status, VerificationStatus::Verified);

        // Piped cached Go test
        let v = run(&[
            ("edit", json!({"path": "pkg/a.go"}), edit_ok()),
            (
                "exec",
                exec("go test ./... | tail -5"),
                exec_out(0, "ok  \texample.com/pkg\t(cached)"),
            ),
        ]);
        assert_eq!(v.status, VerificationStatus::Verified);

        // Mixed cached pass + FAIL must still report Failed (even when piped)
        let v = run(&[
            ("edit", json!({"path": "pkg/a.go"}), edit_ok()),
            (
                "exec",
                exec("go test ./... | tail -5"),
                exec_out(
                    0,
                    "ok  \texample.com/pkg1\t(cached)\nFAIL\texample.com/pkg2\t0.012s",
                ),
            ),
        ]);
        assert_eq!(v.status, VerificationStatus::Failed);
    }

    #[test]
    fn short_circuited_or_fallback_is_not_verified_without_output() {
        // `true || pytest` skips pytest; exit 0 must not mark Verified without runner output.
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            ("exec", exec("true || pytest"), exec_out(0, "(no output)")),
        ]);
        assert_eq!(v.status, VerificationStatus::Unverified);

        // `false || pytest` actually executes pytest; passing runner output marks Verified.
        let v = run(&[
            ("edit", json!({"path": "a.py"}), edit_ok()),
            (
                "exec",
                exec("false || pytest"),
                exec_out(0, "3 passed in 0.1s"),
            ),
        ]);
        assert_eq!(v.status, VerificationStatus::Verified);
    }
}
