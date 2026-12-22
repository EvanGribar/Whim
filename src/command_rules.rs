//! Prefix rules for shell commands: which ones may run without asking, and
//! which ones never run.
//!
//! An allow rule is a word prefix such as `cargo test`. It covers a command only
//! when *every* part of that command is understood and covered. The parser is
//! deliberately strict: command substitution, variables, subshells, background
//! `&`, input redirection, redirection to a file and leading `VAR=value`
//! assignments are never matched, so `cargo test; rm -rf ~` or
//! `cargo test $(curl x)` still asks. When in doubt the answer is "ask".
//!
//! Deny rules are a guard against mistakes, not a security boundary: a command
//! can always be spelled in a way a prefix does not recognise.

/// One simple command: its words with quotes removed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Segment {
    words: Vec<String>,
    /// True when it reads the output of the segment before it (`a | b`).
    piped: bool,
}

/// Split a command into simple commands, or `None` when it uses any shell
/// feature whose effect can't be judged from the words alone.
fn parse(cmd: &str, windows: bool) -> Option<Vec<Segment>> {
    let mut segs: Vec<Segment> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut cur: Option<String> = None;
    let mut piped = false;
    let mut it = cmd.trim().chars().peekable();

    while let Some(c) = it.next() {
        // cmd.exe: variable expansion and its escape character apply everywhere.
        if windows && matches!(c, '%' | '^' | '!' | '\'' | '\n' | '\r') {
            return None;
        }
        match c {
            '$' | '`' | '(' | ')' | '{' | '}' | '<' => return None,
            '#' if cur.is_none() => return None,
            '\'' => {
                let w = cur.get_or_insert_default();
                loop {
                    match it.next()? {
                        '\'' => break,
                        ch => w.push(ch),
                    }
                }
            }
            '"' => {
                let w = cur.get_or_insert_default();
                loop {
                    match it.next()? {
                        '"' => break,
                        '$' | '`' => return None,
                        '%' | '^' | '!' if windows => return None,
                        '\\' => match it.peek().copied() {
                            Some('"') if windows => return None,
                            Some(n @ ('"' | '\\' | '$' | '`')) if !windows => {
                                it.next();
                                w.push(n);
                            }
                            _ => w.push('\\'),
                        },
                        ch => w.push(ch),
                    }
                }
            }
            '\\' if windows => cur.get_or_insert_default().push('\\'),
            '\\' => {
                let n = it.next()?;
                if n != '\n' {
                    cur.get_or_insert_default().push(n);
                }
            }
            '>' => {
                // Only `2>&1`-style duplication and the null device are harmless.
                match cur.as_deref() {
                    None => {}
                    Some("1" | "2") => cur = None,
                    Some(_) => words.extend(cur.take()),
                }
                if it.peek() == Some(&'&') {
                    it.next();
                    if !matches!(it.next()?, '1' | '2') {
                        return None;
                    }
                } else {
                    if it.peek() == Some(&'>') {
                        it.next();
                    }
                    while it.peek() == Some(&' ') {
                        it.next();
                    }
                    let mut target = String::new();
                    while let Some(&n) = it.peek() {
                        if n.is_whitespace() || matches!(n, ';' | '|' | '&') {
                            break;
                        }
                        target.push(n);
                        it.next();
                    }
                    let null = if windows {
                        target.eq_ignore_ascii_case("nul")
                    } else {
                        target == "/dev/null"
                    };
                    if !null {
                        return None;
                    }
                }
                // Something glued to the redirection (`2>&1x`) is not understood.
                if it
                    .peek()
                    .is_some_and(|n| !n.is_whitespace() && !matches!(n, ';' | '|' | '&'))
                {
                    return None;
                }
            }
            ';' | '\n' | '|' | '&' => {
                let doubled = it.peek() == Some(&c);
                if c == '&' && !doubled {
                    return None; // background job, or `&>`
                }
                if c == ';' && (doubled || windows) {
                    return None;
                }
                if doubled && matches!(c, '|' | '&') {
                    it.next();
                }
                words.extend(cur.take());
                if words.is_empty() {
                    if c == '\n' {
                        continue;
                    }
                    return None;
                }
                segs.push(Segment {
                    words: std::mem::take(&mut words),
                    piped,
                });
                piped = c == '|' && !doubled;
            }
            ' ' | '\t' => words.extend(cur.take()),
            // Shells don't split on other whitespace; what they do with it varies.
            c if c.is_whitespace() || c.is_control() => return None,
            c => cur.get_or_insert_default().push(c),
        }
    }
    words.extend(cur.take());
    if words.is_empty() {
        // `a |` and `a &&` are incomplete; a trailing `;` or newline is fine.
        if piped || segs.is_empty() || cmd.trim_end().ends_with('&') {
            return None;
        }
    } else {
        segs.push(Segment { words, piped });
    }
    Some(segs)
}

/// Output filters that can only see what is piped into them, and moving into
/// a subdirectory. These don't need a rule of their own.
fn is_harmless(seg: &Segment) -> bool {
    let args = &seg.words[1..];
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    // `-5`, `-n5`, `-n 5` for the given letters; returns the non-option words.
    let operands = |flags: &str, valued: &str| -> Option<usize> {
        let mut n = 0;
        let mut i = 0;
        while i < args.len() {
            let a = args[i].as_str();
            match a.strip_prefix('-') {
                Some(f) if digits(f) => {}
                Some(f) if f.len() == 1 && valued.contains(f) => {
                    i += 1;
                    if !args
                        .get(i)
                        .is_some_and(|v| digits(v.trim_start_matches('+')))
                    {
                        return None;
                    }
                }
                Some(f) if f.chars().next().is_some_and(|c| valued.contains(c)) => {
                    if !digits(f[1..].trim_start_matches('+')) {
                        return None;
                    }
                }
                Some(f) if !f.is_empty() && f.chars().all(|c| flags.contains(c)) => {}
                Some(_) => return None,
                None => n += 1,
            }
            i += 1;
        }
        Some(n)
    };
    match seg.words[0].as_str() {
        "head" | "tail" if seg.piped => operands("q", "nc") == Some(0),
        "wc" if seg.piped => operands("lwcm", "") == Some(0),
        // One operand is the pattern; a second would be a file to read.
        "grep" if seg.piped => operands("ivnEFPcowxhq", "ABCm") == Some(1),
        "cd" => match args {
            [dir] => {
                !dir.starts_with(['/', '~', '-', '\\'])
                    && !dir.contains(':')
                    && !dir.split(['/', '\\']).any(|c| c == "..")
            }
            _ => false,
        },
        "true" => args.is_empty(),
        _ => false,
    }
}

/// Programs that run whatever they are given, delete or escalate, so "always
/// allow this program" is never offered for them.
const NEVER_OFFER: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "cmd",
    "powershell",
    "pwsh",
    "eval",
    "exec",
    "source",
    ".",
    "env",
    "xargs",
    "sudo",
    "su",
    "doas",
    "nohup",
    "time",
    "timeout",
    "nice",
    "command",
    "python",
    "python3",
    "py",
    "node",
    "deno",
    "bun",
    "ruby",
    "perl",
    "php",
    "lua",
    "osascript",
    "awk",
    "gawk",
    "sed",
    "find",
    "rm",
    "rmdir",
    "del",
    "rd",
    "mv",
    "cp",
    "dd",
    "chmod",
    "chown",
    "kill",
    "pkill",
    "killall",
    "ssh",
    "scp",
    "rsync",
    "curl",
    "wget",
    "nc",
    "npx",
    "bunx",
    "uvx",
    "pipx",
    "tee",
    "ln",
    "start",
    "open",
    // Change what later commands in the same line mean, or where they run.
    "export",
    "set",
    "unset",
    "alias",
    "trap",
    "builtin",
    "hash",
    "cd",
    "pushd",
    // More programs that run what they are given.
    "watch",
    "setsid",
    "stdbuf",
    "ionice",
    "strace",
    "script",
    "parallel",
    "busybox",
    "chroot",
    "entr",
    "expect",
];

/// Shells, which run a command given to them as one string (`sh -c "..."`).
const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "cmd",
    "powershell",
    "pwsh",
];

/// Python modules that run another program's code.
const PYTHON_RUNNERS: &[&str] = &["runpy", "pdb", "trace", "timeit", "profile", "cProfile"];

/// Programs whose second word says what they do (`git status`, `cargo test`).
const SUBCOMMANDS: &[&str] = &[
    "git",
    "cargo",
    "go",
    "npm",
    "pnpm",
    "yarn",
    "docker",
    "make",
    "just",
    "uv",
    "poetry",
    "pip",
    "pip3",
    "dotnet",
    "mvn",
    "gradle",
    "gradlew",
    "./gradlew",
    "kubectl",
    "gh",
    "terraform",
    "bundle",
    "rake",
    "mix",
    "swift",
    "zig",
    "rustup",
    "brew",
    "apt",
    "apt-get",
    "systemctl",
    "composer",
    "flutter",
    "dart",
    "helm",
    "aws",
    "gcloud",
    "az",
    "hatch",
    "pdm",
    "rye",
    "pipenv",
];

/// Second words that only introduce the thing that is really run.
const RUNNERS: &[&str] = &["run", "exec", "x", "tool", "compose", "dlx"];

/// A program's name as rules compare it: without its folder, `.exe`, and
/// differences in case, which Windows and macOS ignore.
fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Like [`program_name`], also without a version (`perl5.36`, `node22`).
fn unversioned(word: &str) -> String {
    let name = program_name(word);
    name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-')
        .to_string()
}

fn never_offer(word: &str) -> bool {
    NEVER_OFFER.contains(&program_name(word).as_str())
        || NEVER_OFFER.contains(&unversioned(word).as_str())
}

/// The rule to offer for a segment, or `None` when only the exact command
/// should be remembered.
fn suggest(seg: &Segment) -> Option<Vec<String>> {
    let w = &seg.words;
    let name = program_name(&w[0]);
    // Quoted words with spaces could not be written back as a rule.
    let plain = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-/:\\@+".contains(c))
    };
    // `python -m pytest` is as specific as `pytest`.
    let versioned_python = name.starts_with("python") || name == "py";
    if versioned_python {
        return match w.as_slice() {
            [_, m, module, ..]
                if m == "-m" && plain(module) && !PYTHON_RUNNERS.contains(&module.as_str()) =>
            {
                Some(w[..3].to_vec())
            }
            _ => None,
        };
    }
    if never_offer(&w[0]) || !plain(&w[0]) {
        return None;
    }
    if !SUBCOMMANDS.contains(&name.as_str()) {
        return Some(w[..1].to_vec());
    }
    let second = w.get(1).filter(|s| plain(s))?;
    if name == "cargo" {
        // `cargo +nightly` alone would cover every subcommand.
        let n = if second.starts_with('+') { 3 } else { 2 };
        return (w.len() >= n && plain(&w[n - 1])).then(|| w[..n].to_vec());
    }
    if RUNNERS.contains(&second.as_str()) {
        // Go up to the word that says what is run (`uv tool run ruff`).
        let last = (2..w.len()).find(|&i| !RUNNERS.contains(&w[i].as_str()))?;
        let runs_anything = never_offer(&w[last]) || w[last].starts_with("python");
        // `rustup run nightly` still leaves open what is run, and `go run` takes
        // any package, also from the network.
        if !plain(&w[last]) || runs_anything || name == "rustup" || name == "go" {
            return None;
        }
        return Some(w[..=last].to_vec());
    }
    Some(w[..2].to_vec())
}

/// Ordered prefix rules. Deny wins over allow.
#[derive(Debug, Clone, Default)]
pub struct CommandRules {
    allow: Vec<Vec<String>>,
    deny: Vec<Vec<String>>,
}

/// Parse the text of one rule: plain words separated by spaces.
pub fn parse_rule(rule: &str) -> Result<Vec<String>, String> {
    let bad = |why: &str| Err(format!("invalid command rule {rule:?}: {why}"));
    match parse(rule, cfg!(windows)) {
        Some(segs) if segs.len() == 1 && !rule.contains('>') => {
            let words = segs.into_iter().next().map(|s| s.words).unwrap_or_default();
            if words[0].contains(['*', '?', '=']) {
                return bad("it must start with a program name");
            }
            Ok(words)
        }
        Some(segs) if segs.is_empty() => bad("it is empty"),
        _ if rule.trim().is_empty() => bad("it is empty"),
        _ => bad("use the first words of one plain command, such as \"cargo test\""),
    }
}

fn covers(rule: &[String], words: &[String]) -> bool {
    words.len() >= rule.len() && rule.iter().zip(words).all(|(r, w)| r == w)
}

/// Whether `rule` appears as consecutive words anywhere, with the program
/// compared by file name (`/usr/bin/git push` matches `git push`).
fn appears(rule: &[String], words: &[String]) -> bool {
    // A rule that names a folder means that program only.
    let qualified = rule[0].contains(['/', '\\']);
    words.windows(rule.len()).any(|win| {
        (win[0] == rule[0] || (!qualified && program_name(&win[0]) == program_name(&rule[0])))
            && win[1..] == rule[1..]
    })
}

fn loose_words(cmd: &str) -> Vec<String> {
    cmd.split(|c: char| c.is_whitespace() || ";|&()$`{}\"'<>".contains(c))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

impl CommandRules {
    pub fn new<S: AsRef<str>>(allow: &[S], deny: &[S]) -> Result<Self, String> {
        let parse_all = |v: &[S]| -> Result<Vec<_>, String> {
            v.iter().map(|r| parse_rule(r.as_ref())).collect()
        };
        Ok(Self {
            allow: parse_all(allow)?,
            deny: parse_all(deny)?,
        })
    }

    pub fn add_allow(&mut self, rule: Vec<String>) {
        if !rule.is_empty() && !self.allow.contains(&rule) {
            self.allow.push(rule);
        }
    }

    pub fn allow_rules(&self) -> Vec<String> {
        self.allow.iter().map(|r| r.join(" ")).collect()
    }

    pub fn deny_rules(&self) -> Vec<String> {
        self.deny.iter().map(|r| r.join(" ")).collect()
    }

    /// The deny rule this command matches, if any.
    pub fn denied(&self, cmd: &str) -> Option<String> {
        if self.deny.is_empty() {
            return None;
        }
        // A shell or a construct we can't parse may hide the command in a
        // string, so those are searched loosely.
        // `docker exec web sh -c "..."`: a shell further along, with an option.
        let nested_shell = |s: &Segment| {
            s.words.windows(2).any(|w| {
                SHELLS.contains(&program_name(&w[0]).as_str()) && w[1].starts_with(['-', '/'])
            })
        };
        let hides = |s: &Segment| {
            s.words.iter().any(|w| w.contains(char::is_whitespace))
                && (suggest(s).is_none() || nested_shell(s))
        };
        let mut words: Vec<Vec<String>> = Vec::new();
        let parsed = parse(cmd, cfg!(windows));
        if parsed.as_ref().is_none_or(|segs| segs.iter().any(hides)) {
            words.push(loose_words(cmd));
        }
        words.extend(parsed.into_iter().flatten().map(|s| s.words));
        self.deny
            .iter()
            .find(|r| words.iter().any(|w| appears(r, w)))
            .map(|r| r.join(" "))
    }

    /// Whether every part of `cmd` is covered by an allow rule.
    pub fn allowed(&self, cmd: &str) -> bool {
        self.uncovered(cmd).is_some_and(|u| u.is_empty())
    }

    /// Segments that still need approval; `None` when the command can't be judged.
    fn uncovered(&self, cmd: &str) -> Option<Vec<Segment>> {
        let segs = parse(cmd, cfg!(windows))?;
        let is_allowed = |s: &Segment| self.allow.iter().any(|r| covers(r, &s.words));
        // `cd sub` alone has nothing to allow, so it is not a reason to run.
        if segs.iter().all(is_harmless) && !segs.iter().any(is_allowed) {
            return Some(segs);
        }
        Some(
            segs.into_iter()
                .filter(|s| !is_harmless(s) && !is_allowed(s))
                .collect(),
        )
    }

    /// The rules that would let `cmd` run without asking next time, or `None`
    /// when no sensible prefix exists.
    pub fn suggestions(&self, cmd: &str) -> Option<Vec<Vec<String>>> {
        let mut out: Vec<Vec<String>> = Vec::new();
        for seg in self.uncovered(cmd)? {
            let rule = suggest(&seg)?;
            if !out.contains(&rule) {
                out.push(rule);
            }
        }
        (!out.is_empty() && out.len() <= 3).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(allow: &[&str], deny: &[&str]) -> CommandRules {
        CommandRules::new(allow, deny).unwrap()
    }

    #[test]
    fn prefix_covers_arguments_but_not_other_programs() {
        let r = rules(&["cargo test", "git status"], &[]);
        for ok in [
            "cargo test",
            "cargo test --lib -- parser",
            "cargo test && git status",
            "cargo test 2>&1 | tail -20",
            "cargo test 2>&1 | grep -A 3 FAILED | head -n 5",
            "cd sub/dir && cargo test",
            "cargo test \"a b\"",
        ] {
            assert!(r.allowed(ok), "{ok}");
        }
        for no in [
            "cargo testing",
            "cargo build",
            "cargo",
            "cargo test && cargo build",
            "./cargo test",
            "cd sub",
        ] {
            assert!(!r.allowed(no), "{no}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn quoting_is_resolved_before_matching() {
        let r = rules(&["cargo test"], &[]);
        assert!(r.allowed("cargo 'test' 'a;b' a\\;b"));
        assert!(!r.allowed("'cargo test'"));
        assert!(!r.allowed("cargo test 'unterminated"));
        assert!(r.allowed("cargo test\ncargo test --doc;"));
    }

    #[test]
    fn anything_that_could_run_or_write_something_else_still_asks() {
        let r = rules(&["cargo test", "echo"], &[]);
        for no in [
            "cargo test; rm -rf ~",
            "cargo test & rm x",
            "cargo test &",
            "cargo test &> out",
            "cargo test || rm x",
            "cargo test | sh",
            "cargo test\nrm x",
            "cargo test $(rm x)",
            "cargo test `rm x`",
            "cargo test \"$(rm x)\"",
            "cargo test \"`rm x`\"",
            "cargo test $HOME",
            "cargo test > src/main.rs",
            "echo x >> ~/.bashrc",
            "echo x 2>err.txt",
            "echo x >&2y",
            "echo x > /dev/nullx",
            "cargo test < /etc/passwd",
            "cargo test <(rm x)",
            "(cargo test)",
            "{ cargo test; }",
            "RUSTC_WRAPPER=./evil cargo test",
            "env cargo test",
            "cargo test |",
            "cargo test &&",
            "| cargo test",
            "cargo\u{a0}test",
            "",
        ] {
            assert!(!r.allowed(no), "{no}");
        }
    }

    #[test]
    fn pipe_filters_may_not_read_files() {
        let r = rules(&["cargo test"], &[]);
        for no in [
            "cargo test | cat /etc/passwd",
            "cargo test | head /etc/passwd",
            "cargo test | tail -n x /etc/passwd",
            "cargo test | grep x /etc/passwd",
            "cargo test | grep -f/etc/passwd x",
            "cargo test | grep -r x",
            "cargo test | grep --file=/etc/passwd",
            "cargo test && head -5",
            "cargo test | wc --files0-from=x",
            "cd .. && cargo test",
            "cd a/../../b && cargo test",
            "cd /tmp && cargo test",
            "cd ~ && cargo test",
            "cd - && cargo test",
            "cd && cargo test",
        ] {
            assert!(!r.allowed(no), "{no}");
        }
    }

    #[test]
    fn windows_shell_syntax_is_judged_by_cmd_rules() {
        let p = |c| parse(c, true);
        assert!(p("cargo test 2>nul && git status").is_some());
        assert_eq!(p(r"cd src\bin").unwrap()[0].words, ["cd", r"src\bin"]);
        for no in [
            "echo %PATH%",
            "echo \"%PATH%\"",
            "echo a^&b",
            "cargo test & del x",
            "echo 'a & b'",
            r#"echo "a\"b & del x""#,
            "cargo test > out.txt",
            "cargo test\ndel x",
            "echo !X!",
        ] {
            assert!(p(no).is_none(), "{no}");
        }
    }

    #[test]
    fn deny_rules_find_the_command_wherever_it_is() {
        let r = rules(&["git"], &["git push", "rm"]);
        for no in [
            "git push",
            "git push --force",
            "git add . && git push",
            "sudo git push",
            "/usr/bin/git push",
            "FOO=1 git push",
            "sh -c 'git push'",
            "echo $(git push)",
            "ls | xargs rm",
            "Git push",
            "git.exe push",
            "docker exec web sh -c \"rm -rf /data\"",
            "watch \"git push\"",
            "watch \"git\tpush\"",
        ] {
            assert!(r.denied(no).is_some(), "{no}");
        }
        for ok in [
            "git status",
            "git commit -m \"git push later\"",
            "echo farm",
        ] {
            assert_eq!(r.denied(ok), None, "{ok}");
        }
    }

    #[test]
    fn deny_rules_match_what_they_say() {
        // A quoted operand still matches when the command is also searched loosely.
        let r = rules(&[], &["rm \"old data\"", "/opt/bin/tool", "git push"]);
        assert!(r.denied("watch rm \"old data\"").is_some());
        // A rule with a folder is about that program only.
        assert!(r.denied("/opt/bin/tool x").is_some());
        assert_eq!(r.denied("tool x"), None);
        // `sh` is a file name here.
        assert_eq!(r.denied("git diff -- sh \"git push\""), None);
    }

    #[test]
    fn suggestions_are_specific_and_skip_programs_that_run_anything() {
        let r = rules(&["git status"], &[]);
        let s = |c: &str| {
            r.suggestions(c)
                .map(|v| v.iter().map(|r| r.join(" ")).collect::<Vec<_>>())
        };
        let one = |t: &str| Some(vec![t.to_string()]);
        assert_eq!(s("cargo test --lib"), one("cargo test"));
        assert_eq!(s("npm run build -- --prod"), one("npm run build"));
        assert_eq!(s("uv run pytest -q"), one("uv run pytest"));
        assert_eq!(s("pytest tests/test_a.py -q"), one("pytest"));
        assert_eq!(s("python3 -m pytest -q"), one("python3 -m pytest"));
        assert_eq!(s("cd web && npm test 2>&1 | tail -5"), one("npm test"));
        assert_eq!(s("git status && cargo fmt"), one("cargo fmt"));
        assert_eq!(
            s("cargo fmt && cargo build"),
            Some(vec!["cargo fmt".into(), "cargo build".into()])
        );
        // The program is recognised by its name, wherever it is installed.
        assert_eq!(s("/usr/bin/git diff"), one("/usr/bin/git diff"));
        assert_eq!(s("cargo +nightly fmt --all"), one("cargo +nightly fmt"));
        assert_eq!(s("uv tool run ruff check"), one("uv tool run ruff"));
        assert_eq!(s("go test ./..."), one("go test"));
        for none in [
            "go run example.com/x@latest",
            "uv tool run",
            "uv tool run bash",
            "rustup run nightly bash x.sh",
            "cargo +nightly",
            "export PATH=./bin",
            "cd ..",
            "alias git=./x",
            "Powershell -File x.ps1",
            "perl5.36 x.pl",
            "watch ls",
            "python3 -m pdb x.py",
            "rm -rf target",
            "bash build.sh",
            "python3 script.py",
            "uv run python x.py",
            "sudo cargo test",
            "curl https://x",
            "git -C .. status",
            "cargo test $(x)",
            "X=1 cargo test",
            "a && b && c && d",
        ] {
            assert_eq!(s(none), None, "{none}");
        }
        // Accepting every suggestion is enough to run the command.
        let mut r2 = CommandRules::default();
        let cmd = "cd web && npm run build && cargo fmt | head -3";
        for rule in r2.suggestions(cmd).unwrap() {
            r2.add_allow(rule);
        }
        assert!(r2.allowed(cmd));
    }

    #[test]
    fn rules_must_be_plain_words() {
        assert!(parse_rule("cargo test").is_ok());
        for bad in ["", "  ", "a && b", "*", "a > /dev/null", "$X", "A=1 b"] {
            assert!(parse_rule(bad).is_err(), "{bad:?}");
        }
    }
}
