//! Reading the user's messages in an interactive session.
//!
//! On a terminal this is a line editor: arrow keys, history kept per workspace,
//! Tab completion for `/commands` and `@paths`, Alt-Enter for a new line, and
//! pasted text that spans lines stays one message. Otherwise (a pipe, or
//! `TERM=dumb`) lines are read as they come.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::MemHistory;
use rustyline::validate::Validator;
use rustyline::{
    Cmd, ConditionalEventHandler, Config, Context, Editor, Event, EventContext, EventHandler,
    Helper, KeyCode, KeyEvent, Modifiers, RepeatCount,
};

use crate::fileio;
use crate::redact::Redactor;
use crate::workspace::{IGNORED_DIRS, Workspace};

const MAX_HISTORY: usize = 500;
const MAX_HISTORY_BYTES: u64 = 1024 * 1024;
/// Longer messages (pasted logs, for example) are not worth recalling.
const MAX_ENTRY_BYTES: usize = 8 * 1024;
const MAX_CANDIDATES: usize = 200;

/// Slash commands offered by Tab completion.
pub const COMMANDS: &[&str] = &[
    "allow",
    "checkpoints",
    "compact",
    "context",
    "delegate",
    "exec",
    "exit",
    "fork",
    "help",
    "jobs",
    "map",
    "plan",
    "until",
    "image",
    "effort",
    "profile",
    "reset",
    "restore",
    "rewind",
    "session",
    "sessions",
    "skill",
    "tests",
    "tools",
    "undo",
];

#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    Message(String),
    /// Ctrl-C at the prompt.
    Interrupted,
    End,
}

struct Assist {
    ws: Workspace,
}

/// The `@path` being typed at the end of `head`: where the path starts.
fn mention_start(head: &str) -> Option<usize> {
    let word = head.rfind(char::is_whitespace).map_or(0, |i| {
        i + head[i..].chars().next().map_or(1, char::len_utf8)
    });
    head[word..].starts_with('@').then_some(word + 1)
}

/// Workspace entries that complete a partly typed relative path.
fn complete_path(ws: &Workspace, partial: &str) -> Vec<String> {
    let (dir, prefix) = match partial.rfind('/') {
        Some(i) => partial.split_at(i + 1),
        None => ("", partial),
    };
    let Ok(real) = ws.resolve(if dir.is_empty() { "." } else { dir }) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(real) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            let hidden = name.starts_with('.') && !prefix.starts_with('.');
            // Names with spaces or control characters can't be typed as one word.
            let odd = name.contains(|c: char| c.is_whitespace() || c.is_control());
            if !name.starts_with(prefix)
                || hidden
                || odd
                || (is_dir && IGNORED_DIRS.contains(&name.as_str()))
            {
                return None;
            }
            Some(format!("{dir}{name}{}", if is_dir { "/" } else { "" }))
        })
        .collect();
    out.sort();
    out.truncate(MAX_CANDIDATES);
    out
}

impl Completer for Assist {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let head = &line[..pos];
        if let Some(cmd) = head.strip_prefix('/')
            && !cmd.contains(char::is_whitespace)
        {
            let found = COMMANDS.iter().filter(|c| c.starts_with(cmd));
            return Ok((
                1,
                found
                    .map(|c| Pair {
                        display: format!("/{c}"),
                        replacement: c.to_string(),
                    })
                    .collect(),
            ));
        }
        let Some(start) = mention_start(head) else {
            return Ok((pos, Vec::new()));
        };
        let found = complete_path(&self.ws, &head[start..]);
        Ok((
            start,
            found
                .into_iter()
                .map(|p| Pair {
                    display: p.clone(),
                    replacement: p,
                })
                .collect(),
        ))
    }
}

/// Enter after a trailing `\` starts a new line instead of sending. The text up
/// to each such `\` is kept, so that afterwards only those are removed and not
/// a backslash that ends a line of pasted text.
#[derive(Clone, Default)]
struct ContinueLine(Arc<Mutex<Vec<String>>>);

impl ContinueLine {
    fn prefixes(&self) -> MutexGuard<'_, Vec<String>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn strip(&self, mut line: String) -> String {
        let mut typed = std::mem::take(&mut *self.prefixes());
        typed.sort_by_key(|p| std::cmp::Reverse(p.len()));
        typed.dedup();
        for p in typed {
            if line.starts_with(&p) && line[p.len()..].starts_with('\n') {
                line.remove(p.len() - 1);
            }
        }
        line
    }
}

impl ConditionalEventHandler for ContinueLine {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext) -> Option<Cmd> {
        let line = ctx.line();
        (ctx.pos() == line.len() && line.ends_with('\\')).then(|| {
            self.prefixes().push(line.to_string());
            Cmd::Newline
        })
    }
}

impl Validator for Assist {}
impl Hinter for Assist {
    type Hint = String;
}
impl Highlighter for Assist {}
impl Helper for Assist {}

pub struct LineInput {
    editor: Option<(Editor<Assist, MemHistory>, ContinueLine)>,
    /// Where history is kept; `None` keeps it in memory only.
    history: Option<PathBuf>,
    ws: Workspace,
    redactor: Redactor,
}

/// One JSON string per line, so messages with line breaks survive.
fn parse_history(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    out.drain(..out.len().saturating_sub(MAX_HISTORY));
    out
}

impl LineInput {
    /// `persist` keeps history in the workspace's private `.whim` directory.
    pub fn new(ws: &Workspace, persist: bool, redactor: Redactor) -> Self {
        let capable = io::stdin().is_terminal()
            && io::stdout().is_terminal()
            && std::env::var("TERM").map_or(true, |t| t != "dumb");
        let mut input = Self {
            editor: capable.then(|| Self::editor(ws)).flatten(),
            history: persist.then(|| ws.root().join(".whim").join("history")),
            ws: ws.clone(),
            redactor,
        };
        for entry in input.saved_history() {
            if let Some((ed, _)) = input.editor.as_mut() {
                let _ = ed.add_history_entry(entry);
            }
        }
        input
    }

    fn editor(ws: &Workspace) -> Option<(Editor<Assist, MemHistory>, ContinueLine)> {
        let typed = ContinueLine::default();
        let config = Config::builder()
            .max_history_size(MAX_HISTORY)
            .ok()?
            .completion_type(rustyline::CompletionType::List)
            .auto_add_history(false)
            .build();
        let mut ed = {
            let history = MemHistory::with_config(&config);
            Editor::with_history(config, history).ok()?
        };
        ed.set_helper(Some(Assist { ws: ws.clone() }));
        // Not Ctrl-J: Enter pressed while a task is still running arrives as one.
        ed.bind_sequence(KeyEvent(KeyCode::Enter, Modifiers::ALT), Cmd::Newline);
        ed.bind_sequence(
            KeyEvent(KeyCode::Enter, Modifiers::NONE),
            EventHandler::Conditional(Box::new(typed.clone())),
        );
        Some((ed, typed))
    }

    fn saved_history(&self) -> Vec<String> {
        self.history
            .as_ref()
            .and_then(|p| fileio::display_text(&self.ws, p, MAX_HISTORY_BYTES))
            .map(|t| parse_history(&t))
            .unwrap_or_default()
    }

    /// Read one message. `styled` must look as wide as `prompt`.
    pub fn read(&mut self, prompt: &str, styled: &str) -> io::Result<Input> {
        let Some((ed, typed)) = self.editor.as_mut() else {
            return read_plain(styled);
        };
        // Left over from a message that was given up with Ctrl-C.
        typed.prefixes().clear();
        let mut message = String::new();
        loop {
            let first = message.is_empty();
            let res = if first {
                ed.readline(&(prompt, styled))
            } else {
                ed.readline("… ")
            };
            match res {
                Ok(line) => message.push_str(&typed.strip(line)),
                Err(ReadlineError::Interrupted) => return Ok(Input::Interrupted),
                Err(ReadlineError::Eof) if first => return Ok(Input::End),
                Err(ReadlineError::Eof) => break,
                Err(ReadlineError::Io(e)) => return Err(e),
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
            if !paste_continues() {
                break;
            }
            message.push('\n');
        }
        self.remember(&message);
        Ok(Input::Message(message))
    }

    fn remember(&mut self, message: &str) {
        let message = self.redactor.text(message.trim());
        let Some((ed, _)) = self.editor.as_mut() else {
            return;
        };
        if message.is_empty() || message.len() > MAX_ENTRY_BYTES {
            return;
        }
        if !matches!(ed.add_history_entry(message.as_str()), Ok(true)) {
            return; // same as the previous entry
        }
        let Some(path) = &self.history else { return };
        // Re-read, so two sessions in one workspace don't drop each other's entries.
        let mut entries = self.saved_history();
        entries.push(message);
        entries.drain(..entries.len().saturating_sub(MAX_HISTORY));
        let mut data = String::new();
        for e in &entries {
            data.push_str(&serde_json::to_string(e).unwrap_or_default());
            data.push('\n');
        }
        // The next read would refuse an oversized file and start over.
        while data.len() as u64 > MAX_HISTORY_BYTES {
            let cut = data.find('\n').map_or(data.len(), |i| i + 1);
            data.drain(..cut);
        }
        // History is a convenience: failing to save it is not worth an error.
        if fileio::atomic_write(&self.ws, path, data.as_bytes()).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
}

/// Lines from a pipe or a terminal that can't be edited on.
fn read_plain(prompt: &str) -> io::Result<Input> {
    let mut err = io::stderr();
    let _ = write!(err, "{prompt}").and_then(|()| err.flush());
    let mut input = String::new();
    loop {
        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line)? == 0 {
            return Ok(if input.is_empty() {
                Input::End
            } else {
                Input::Message(input)
            });
        }
        let line = line.trim_end_matches(['\n', '\r']);
        match line.strip_suffix('\\') {
            Some(more) => {
                input.push_str(more);
                input.push('\n');
                let _ = write!(err, "… ").and_then(|()| err.flush());
            }
            None => {
                input.push_str(line);
                return Ok(Input::Message(input));
            }
        }
    }
}

/// Unix terminals mark pasted text, so the editor already kept it together.
#[cfg(not(windows))]
fn paste_continues() -> bool {
    false
}

/// The Windows console sends a paste as key presses, line breaks included.
/// More characters already waiting right after Enter means this is one: nobody
/// types that fast.
#[cfg(windows)]
fn paste_continues() -> bool {
    use windows_sys::Win32::System::Console::{
        GetStdHandle, INPUT_RECORD, KEY_EVENT, PeekConsoleInputW, STD_INPUT_HANDLE,
    };
    std::thread::sleep(std::time::Duration::from_millis(15));
    let mut read = 0u32;
    // SAFETY: the buffer is valid for the length passed; INPUT_RECORD is plain data.
    unsafe {
        let mut buf: [INPUT_RECORD; 64] = std::mem::zeroed();
        let ok = PeekConsoleInputW(
            GetStdHandle(STD_INPUT_HANDLE),
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut read,
        );
        ok != 0
            && buf[..read as usize].iter().any(|r| {
                r.EventType == KEY_EVENT as u16
                    && r.Event.KeyEvent.bKeyDown != 0
                    && r.Event.KeyEvent.uChar.UnicodeChar != 0
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        for d in ["src/bin", "target", ".whim"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        for f in ["src/main.rs", "src/map.rs", "setup.py", ".env", "a b.txt"] {
            std::fs::write(dir.path().join(f), "").unwrap();
        }
        let ws = Workspace::new(dir.path()).unwrap();
        (dir, ws)
    }

    #[test]
    fn completes_commands_and_mentioned_paths() {
        let (_d, ws) = ws();
        let assist = Assist { ws };
        let hist = MemHistory::new();
        let complete = |line: &str| {
            let (start, c) = assist
                .complete(line, line.len(), &Context::new(&hist))
                .unwrap();
            let c: Vec<String> = c.into_iter().map(|p| p.replacement).collect();
            (start, c)
        };
        assert_eq!(
            complete("/co"),
            (1, vec!["compact".into(), "context".into()])
        );
        assert_eq!(
            complete("fix @src/ma"),
            (5, vec!["src/main.rs".into(), "src/map.rs".into()])
        );
        // Build output, hidden files and names with spaces are left out.
        assert_eq!(complete("@").1, ["setup.py", "src/"]);
        assert_eq!(complete("@.e").1, [".env"]);
        assert!(complete("@../").1.is_empty(), "never lists outside");
        assert!(complete("mail me@src").1.is_empty());
        assert!(complete("plain").1.is_empty());
    }

    #[test]
    fn history_survives_line_breaks_damage_and_growth() {
        assert_eq!(parse_history("\"a\\nb\"\nnot json\n\"c\"\n"), ["a\nb", "c"]);
        let many: String = (0..MAX_HISTORY + 5).map(|i| format!("\"{i}\"\n")).collect();
        let h = parse_history(&many);
        assert_eq!((h.len(), h[0].as_str()), (MAX_HISTORY, "5"));
    }

    #[test]
    fn only_typed_continuation_backslashes_are_removed() {
        let c = ContinueLine::default();
        c.prefixes().extend(["a\\".into(), "a\\\nb\\".into()]);
        assert_eq!(c.strip("a\\\nb\\\nc \\\nd".into()), "a\nb\nc \\\nd");
        assert!(c.prefixes().is_empty());
        // The line was edited after the backslash was typed.
        c.prefixes().push("x\\".into());
        assert_eq!(c.strip("y\\\nz".into()), "y\\\nz");
    }

    #[test]
    fn every_command_in_help_is_completed() {
        let help: Vec<&str> = crate::cli::CHAT_HELP
            .lines()
            .filter_map(|l| l.strip_prefix('/'))
            .filter_map(|l| l.split_whitespace().next())
            .collect();
        for c in &help {
            assert!(COMMANDS.contains(c), "/{c} is missing from completion");
        }
        assert_eq!(help.len() + 1, COMMANDS.len(), "all but /help itself");
    }
}
