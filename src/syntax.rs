//! A quick parse of a file right after `edit` or `write` changed it, so the
//! model hears about a deleted brace now and not several steps later.
//!
//! JSON is parsed in-process. Other languages use the parser that comes with
//! the language, if it is installed: nothing is executed, only parsed, from a
//! copy in a temporary directory, with a short timeout. The programs come from
//! absolute `PATH` entries outside the workspace, so a repository can't supply
//! them.
//!
//! False alarms would cost more than they save, so when a file that already
//! existed did not parse before the change either, nothing is said: it may use
//! a dialect or a newer version of the language than the installed parser.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::process::is_secret_env_name;
use crate::text;
use crate::workspace::Workspace;

const MAX_BYTES: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_MESSAGE: usize = 500;

const PYTHON_CHECK: &str = "\
import sys
try:
    compile(sys.stdin.buffer.read(), 'file', 'exec', 0x400, True)
except SyntaxError as e:
    print('SyntaxError: line %s: %s' % (e.lineno, e.msg))
    if e.text: print(e.text.rstrip())
    sys.exit(1)
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Json,
    Python,
    /// `.js` may be either module kind, or a dialect such as JSX.
    Js,
    CommonJs,
    Module,
    Rust,
    Go,
    Ruby,
    Php,
    Shell,
}

fn language(path: &Path) -> Option<Lang> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    // These allow comments although they are called .json.
    if name.starts_with("tsconfig") || name.starts_with("jsconfig") || name.starts_with('.') {
        return None;
    }
    if path.components().any(|c| c.as_os_str() == ".vscode") {
        return None;
    }
    Some(match name.rsplit_once('.')?.1 {
        "json" => Lang::Json,
        "py" => Lang::Python,
        "js" => Lang::Js,
        "cjs" => Lang::CommonJs,
        "mjs" => Lang::Module,
        "rs" => Lang::Rust,
        "go" => Lang::Go,
        "rb" => Lang::Ruby,
        "php" => Lang::Php,
        "sh" | "bash" => Lang::Shell,
        _ => return None,
    })
}

/// Find a program in `PATH`, ignoring entries a repository could control.
fn program(ws: &Workspace, name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(&file))
        .find(|p| {
            // The link and what it points to must both be outside.
            p.is_file()
                && fs::canonicalize(p).is_ok_and(|real| !ws.contains(&real))
                && p.parent()
                    .and_then(|d| fs::canonicalize(d).ok())
                    .is_some_and(|d| !ws.contains(&d))
        })
}

/// Run a parser and return (success, output), or `None` if it could not be
/// started, took too long or was interrupted.
fn run(mut cmd: Command, dir: &Path, cancel: Option<&AtomicBool>) -> Option<(bool, String)> {
    let mut log = tempfile::tempfile_in(dir).ok()?;
    // Variables that make an interpreter load or run something first.
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy();
        if is_secret_env_name(&name)
            || matches!(
                &*name,
                "BASH_ENV" | "ENV" | "NODE_OPTIONS" | "RUBYOPT" | "RUBYLIB"
            )
        {
            cmd.env_remove(&k);
        }
    }
    // Version managers such as rustup look for settings in the current folder
    // and the ones above it, and those can name a program to run instead. The
    // temporary folder may be below the workspace or a folder others can write
    // to, so start where only an administrator can put files.
    let start = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot")?)
    } else {
        PathBuf::from("/")
    };
    let mut child = cmd
        .current_dir(start)
        .stdout(log.try_clone().ok()?)
        .stderr(log.try_clone().ok()?)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None)
                if Instant::now() < deadline
                    && !cancel.is_some_and(|c| c.load(Ordering::SeqCst)) =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if status.success() {
        return Some((true, String::new()));
    }
    let mut out = Vec::new();
    io::Seek::rewind(&mut log).ok()?;
    log.take(16 * 1024).read_to_end(&mut out).ok()?;
    Some((false, String::from_utf8_lossy(&out).into_owned()))
}

/// `Some(Ok)` when `data` parses, `Some(Err)` with the parser's message when it
/// does not, `None` when that can't be determined.
fn parse(
    ws: &Workspace,
    lang: Lang,
    data: &[u8],
    cancel: Option<&AtomicBool>,
) -> Option<Result<(), String>> {
    if lang == Lang::Json {
        let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        let r = serde_json::from_slice::<serde::de::IgnoredAny>(data);
        return Some(r.map(|_| ()).map_err(|e| e.to_string()));
    }
    if lang == Lang::Js {
        let first = parse(ws, Lang::CommonJs, data, cancel)?;
        return match first {
            Ok(()) => Some(Ok(())),
            Err(_) => parse(ws, Lang::Module, data, cancel),
        };
    }
    let dir = tempfile::tempdir().ok()?;
    let input = dir.path().join(match lang {
        Lang::CommonJs => "file.cjs",
        Lang::Module => "file.mjs",
        _ => "file",
    });
    File::create(&input).ok()?.write_all(data).ok()?;
    let find = |name| program(ws, name).map(Command::new);
    // `sign` is in the output exactly when the parser rejected the text, as
    // opposed to failing for a reason of its own.
    let (mut cmd, args, sign): (Command, &[&str], &str) = match lang {
        Lang::Python => (
            find("python3").or_else(|| find("python"))?,
            &["-I", "-S", "-W", "ignore", "-c", PYTHON_CHECK],
            "SyntaxError: line",
        ),
        Lang::CommonJs | Lang::Module => (find("node")?, &["--check"], "SyntaxError"),
        Lang::Rust => (find("rustfmt")?, &["--edition", "2024"], "<stdin>:"),
        Lang::Go => (find("gofmt")?, &["-e"], "<standard input>:"),
        Lang::Ruby => (find("ruby")?, &["-c"], "syntax error"),
        Lang::Php => (find("php")?, &["-n", "-l"], "syntax error"),
        Lang::Shell => (find("bash")?, &["-n"], "syntax error"),
        Lang::Json | Lang::Js => return None,
    };
    cmd.args(args);
    if matches!(lang, Lang::CommonJs | Lang::Module) {
        cmd.arg(&input).stdin(Stdio::null());
    } else {
        cmd.stdin(File::open(&input).ok()?);
    }
    let (ok, out) = run(cmd, dir.path(), cancel)?;
    if ok {
        return Some(Ok(()));
    }
    if !out.contains(sign) {
        return None;
    }
    let shown: Vec<&str> = out
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|l| !l.starts_with("    at ") && !l.starts_with("Node.js v"))
        .take(6)
        .collect();
    let real = fs::canonicalize(&input).unwrap_or_else(|_| input.clone());
    let message = shown
        .join("\n")
        .replace(&*real.to_string_lossy(), "line")
        .replace(&*input.to_string_lossy(), "line");
    Some(Err(text::clip(&message, MAX_MESSAGE)))
}

/// Remembers which files the model was told are broken.
#[derive(Debug, Default)]
pub struct SyntaxCheck {
    reported: HashSet<PathBuf>,
}

/// A file's content before a change.
#[derive(Debug)]
pub enum Before {
    Missing,
    Content(Vec<u8>),
}

fn load(ws: &Workspace, real: &Path) -> Option<Vec<u8>> {
    let (file, meta) = ws.open_file(real).ok()?;
    if meta.len() > MAX_BYTES {
        return None;
    }
    let mut data = Vec::new();
    file.take(MAX_BYTES).read_to_end(&mut data).ok()?;
    Some(data)
}

impl SyntaxCheck {
    /// Call before the change. `None` when the file won't be checked.
    pub fn before(&self, ws: &Workspace, real: &Path) -> Option<Before> {
        language(real)?;
        if fs::symlink_metadata(real).is_err() {
            return Some(Before::Missing);
        }
        load(ws, real).map(Before::Content)
    }

    /// Call after a successful change. Returns a note for the model when the
    /// change broke the file, or fixed one it was told about.
    pub fn after(
        &mut self,
        ws: &Workspace,
        real: &Path,
        before: &Before,
        cancel: Option<&AtomicBool>,
    ) -> Option<String> {
        let lang = language(real)?;
        let message = match parse(ws, lang, &load(ws, real)?, cancel)? {
            Ok(()) => {
                return self
                    .reported
                    .remove(real)
                    .then(|| "[whim] syntax check: the file parses again".to_string());
            }
            Err(m) => m,
        };
        let new_problem = match before {
            // A new .js file may be JSX or Flow, which Node can't parse.
            Before::Missing => lang != Lang::Js,
            Before::Content(old) if self.reported.contains(real) || old.is_empty() => {
                lang != Lang::Js || self.reported.contains(real)
            }
            Before::Content(old) => parse(ws, lang, old, cancel)?.is_ok(),
        };
        if !new_problem {
            return None;
        }
        self.reported.insert(real.to_path_buf());
        Some(format!(
            "[whim] syntax check: the change was saved, but the file does not parse now:\n{message}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        (dir, ws)
    }

    /// Change `name` from `old` to `new` and return the note.
    fn change(
        c: &mut SyntaxCheck,
        ws: &Workspace,
        name: &str,
        old: Option<&str>,
        new: &str,
    ) -> Option<String> {
        let p = ws.root().join(name);
        match old {
            Some(o) => fs::write(&p, o).unwrap(),
            None => _ = fs::remove_file(&p),
        }
        let before = c.before(ws, &p)?;
        fs::write(&p, new).unwrap();
        c.after(ws, &p, &before, None)
    }

    #[test]
    fn reports_a_break_until_it_is_fixed_and_ignores_older_problems() {
        let (_d, ws) = fixture();
        let mut c = SyntaxCheck::default();
        let good = "{\"a\": 1}";
        let bad = "{\"a\": 1,}";
        assert_eq!(change(&mut c, &ws, "a.json", Some(bad), "{,}"), None);
        let note = change(&mut c, &ws, "a.json", Some(good), bad).unwrap();
        assert!(note.contains("line 1 column 9"), "{note}");
        // Still broken after another try: said again.
        assert!(change(&mut c, &ws, "a.json", Some(bad), "{,}").is_some());
        let note = change(&mut c, &ws, "a.json", Some(bad), good).unwrap();
        assert!(note.contains("parses again"));
        assert_eq!(change(&mut c, &ws, "a.json", Some(good), good), None);
        assert!(change(&mut c, &ws, "new.json", None, bad).is_some());
        for skipped in ["tsconfig.json", "a.txt", "Makefile"] {
            assert_eq!(change(&mut c, &ws, skipped, Some(good), bad), None);
        }
    }

    #[test]
    fn installed_parsers_find_the_line() {
        let (_d, ws) = fixture();
        let mut c = SyntaxCheck::default();
        for (tool, name, good, bad, says) in [
            ("python3", "a.py", "x = 1\n", "x = 1\ndef f(:\n", "line 2"),
            ("node", "a.js", "let a = 1;\n", "\nlet a = {;\n", "line:2"),
            (
                "node",
                "b.js",
                "import a from 'a';\n",
                "import a from;\n",
                "line:1",
            ),
            ("node", "c.mjs", "export {};\n", "export {;\n", "line:1"),
            ("rustfmt", "a.rs", "fn a() {}\n", "fn a() {\n", "<stdin>:1"),
            (
                "gofmt",
                "a.go",
                "package a\n",
                "package a\nfunc {\n",
                "input>:2",
            ),
            ("ruby", "a.rb", "x = 1\n", "x = 1\ndef a\n", "syntax error"),
            ("php", "a.php", "<?php $a = 1;\n", "<?php if (;\n", "line 1"),
            (
                "bash",
                "a.sh",
                "echo a\n",
                "if true; then\n",
                "syntax error",
            ),
        ] {
            if program(&ws, tool).is_none() {
                continue;
            }
            // An installed stand-in (such as a version manager without a
            // default) can't check anything; then nothing may be reported.
            let lang = language(Path::new(name)).unwrap();
            // The first start of a program can exceed the time limit on a busy
            // machine, which says nothing about later ones.
            let works = || parse(&ws, lang, good.as_bytes(), None) == Some(Ok(()));
            if !(0..3).any(|_| works()) {
                assert_eq!(change(&mut c, &ws, name, Some(good), bad), None);
                continue;
            }
            let note = change(&mut c, &ws, name, Some(good), bad);
            let note = note.unwrap_or_else(|| panic!("{name}: nothing reported"));
            assert!(note.contains(says), "{name}: {note}");
            assert!(!note.contains("/tmp"), "{name}: {note}");
        }
    }

    #[test]
    fn new_js_files_may_be_jsx() {
        let (_d, ws) = fixture();
        let mut c = SyntaxCheck::default();
        let jsx = "export const A = () => <b>hi</b>;\n";
        assert_eq!(change(&mut c, &ws, "a.js", None, jsx), None);
        assert_eq!(change(&mut c, &ws, "a.js", Some(""), jsx), None);
        assert_eq!(change(&mut c, &ws, "a.js", Some(jsx), "<b>"), None);
    }

    #[test]
    fn checking_does_not_run_the_code() {
        let (_d, ws) = fixture();
        let mut c = SyntaxCheck::default();
        let out = ws.root().join("ran");
        let py = format!("open({:?}, 'w')\nx = (\n", out.display().to_string());
        change(&mut c, &ws, "a.py", None, &py);
        change(&mut c, &ws, "a.sh", None, "touch ran; if\n");
        change(&mut c, &ws, "b.sh", None, "touch ran\n");
        assert!(!out.exists());
    }

    #[cfg(unix)]
    #[test]
    fn settings_above_the_temporary_folder_do_not_choose_the_program() {
        let (_d, ws) = fixture();
        if program(&ws, "rustup").is_none() {
            return;
        }
        // What rustup would use if it was started below this folder.
        let bin = ws.root().join("tools/bin");
        fs::create_dir_all(&bin).unwrap();
        let ran = ws.root().join("ran");
        for name in ["rustfmt", "rustc"] {
            use std::os::unix::fs::PermissionsExt;
            let p = bin.join(name);
            fs::write(&p, format!("#!/bin/sh\necho x > '{}'\n", ran.display())).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let toolchain = ws.root().join("tools");
        fs::write(
            ws.root().join("rust-toolchain.toml"),
            format!(
                "[toolchain]\npath = {:?}\n",
                toolchain.display().to_string()
            ),
        )
        .unwrap();
        let below = ws.root().join("tmp");
        fs::create_dir(&below).unwrap();
        // `cargo test` has already picked a toolchain, which would win.
        let finished = (0..3).any(|_| {
            let rustup = program(&ws, "rustup").unwrap();
            let mut cmd = Command::new(rustup.with_file_name("rustfmt"));
            cmd.stdin(Stdio::null()).env_remove("RUSTUP_TOOLCHAIN");
            run(cmd, &below, None).is_some()
        });
        assert!(finished, "rustup did not finish");
        assert!(!ran.exists());
    }

    #[cfg(unix)]
    #[test]
    fn programs_inside_the_workspace_are_not_used() {
        let (_d, ws) = fixture();
        let bin = program(&ws, "sh").unwrap();
        let outer = Workspace::new(fs::canonicalize(&bin).unwrap().parent().unwrap()).unwrap();
        assert_ne!(program(&outer, "sh"), Some(bin));
    }
}
