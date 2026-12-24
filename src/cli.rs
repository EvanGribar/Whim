//! Command-line interface and interactive terminal front end.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::agent::{
    Agent, AgentConfig, AgentResult, SYSTEM_PROMPT, Status, UiEvent, valid_session_id,
};
use crate::chatgpt;
use crate::command_rules::{CommandRules, parse_rule};
use crate::compat::parse_effort;
use crate::config::{self, Overrides, PRESETS, Settings};
use crate::context::{ContextBudget, estimate_schema_tokens, estimate_tokens};
use crate::diff::{Diff, LineKind, diff};
use crate::events::{load_events, summarize};
use crate::fileio;
use crate::image::Image;
use crate::input::{Input, LineInput};
use crate::instructions::{self, Instructions};
use crate::jobs::{self, JobState};
use crate::mcp;
use crate::permissions::{Approval, Capability, Mode, PermissionPolicy};
use crate::provider::{Api, OpenAiConfig, OpenAiProvider, Progress, TokenSource};
use crate::redact::Redactor;
use crate::text;
use crate::tools::{ToolOutput, default_registry, is_background, preview_edit};
use crate::verify::{Verification, VerificationStatus};
use crate::workspace::Workspace;
use crate::{catalog::Catalog, workflows};

const USAGE: &str = "\
whim - compact coding agent for hosted and local models

USAGE:
  whim [chat] [OPTIONS]            Interactive session (default on a terminal)
  whim run [OPTIONS] <TASK>...     Run one task and exit (TASK '-' reads stdin)
  whim plan <TASK>                 Read-only investigation and implementation plan
  whim fork [SESSION]              Copy conversation to a new session
  whim profile [SESSION]           Offline per-tool statistics and repeated reads
  whim map [QUERY]                 Ranked source outline
  whim tests <PATH>...             Suggest affected tests without executing them
  whim nav ACTION FILE LINE COL    Query definition, references, hover or callers
  whim worktree <NAME>             Create a sibling worktree at HEAD
  whim delegate <NAME> <TASK>      Run a bounded agent in a new worktree
  whim resume [SESSION] [TASK]     Continue a saved session (chat if no TASK);
                                   without SESSION, the most recent one
  whim continue [TASK]             Continue the most recent session
  whim undo [SESSION] [--force]    Revert the file changes of a session's last task
                                   that changed files (default: most recent session)
  whim sessions [-w DIR]           List saved sessions, most recent last
  whim inspect <SESSION> [--json]  Summarize a session's event log
  whim tools [--json]              Show tool schemas and static prompt size
  whim mcp [--json]                Start configured MCP servers and list their tools
  whim config                      Show effective settings
  whim login                       Sign in with ChatGPT to use your Plus or Pro plan
  whim logout [--forget]           Sign out; --forget also allows another account
  whim models                      List the models your ChatGPT plan offers

OPTIONS:
      --skill NAME          Load user skills/NAME/SKILL.md for a task
      --route MODE          fast | strong | auto (uses WHIM_FAST_MODEL on same endpoint)
      --until <COMMAND>     When the model says it is done, run COMMAND; if it fails,
                            give the output back and let the model continue
      --image <FILE>        Send a PNG, JPEG, GIF or WebP with the task (repeatable)
      --effort <LEVEL>      Reasoning effort: none | minimal | low | medium | high |
                            xhigh | max (which ones work depends on the model)
      --retries <N>         Extra attempts after a rate limit or overload (default: 3)
      --map                 Attach a ranked outline to a task
      --lsp-server PATH     Absolute language server executable for nav or agent tools
      --lsp-arg ARG         Argument for the server, repeatable
      --file PATH           Undo only this file
      --checkpoint ID       Undo through this checkpoint, inclusive
  -w, --workspace <DIR>     Workspace root (default: .)
      --provider <NAME>     llamacpp | ollama | lmstudio | vllm | openai | chatgpt |
                            openrouter | custom
      --base-url <URL>      OpenAI-compatible base URL (overrides the preset)
  -m, --model <NAME>        Model name sent to the server
      --api-key-env <VAR>   Read the API key from this environment variable
      --exec <MODE>         Shell commands: ask | allow | deny (default: ask)
      --allow-cmd <PREFIX>  Run commands starting with PREFIX, such as \"cargo test\",
                            without asking when --exec is ask (repeatable)
      --deny-cmd <PREFIX>   Always refuse commands starting with PREFIX (repeatable)
      --write <MODE>        File edits: allow | ask | deny (default: allow)
      --mcp <MODE>          MCP server tools: ask | allow | deny (default: ask;
                            overrides per-server settings when given)
      --no-mcp              Do not start MCP servers
      --max-turns <N>       Model turns per task (default: 16)
      --max-tokens <N>      Max completion tokens per turn (default: 1024)
      --context-budget <N>  Prompt token budget; older history is compacted to
                            stay under it (default: 12288)
      --test-cmd <PREFIX>   Also count commands starting with PREFIX as test runs
                            when reporting verification (repeatable)
      --temperature <F>     Sampling temperature (default: 0)
      --seed <N>            Sampling seed (default: 0)
      --no-stream           Disable streaming responses
      --no-cache            Do not send prompt cache hints (llama.cpp, Claude on OpenRouter)
      --allow-insecure-http Allow sending an API key over http:// to a non-local host
      --reasoning-answer <on|off>
                            Use a thinking model's reasoning as the answer when it
                            returns no answer text (default: on for local servers)
      --no-instructions     Do not load AGENTS.md / CLAUDE.md instruction files
      --answer-format-retry <on|off>
                            When the task asks for only a value and the answer
                            explains it, ask the model once to restate it (default: on)
      --verify-nudge <on|off>
                            When the model finishes with changes that no test has
                            covered, ask it once to run one (default: on)
      --syntax-check <on|off>
                            After an edit or write, parse the file and tell the
                            model if the change broke it (default: on)
      --no-persist          Do not write session files under .whim/
      --json                (run) Print a JSON result
      --force               (undo) Restore files even if they changed since Whim
                            edited them
  -h, --help                Show this help
  -V, --version             Show version

Settings are read from the user config file (see `whim config`), then WHIM_*
environment variables, then flags. Workspace files never change settings.

Instruction files: AGENTS.md next to the user config file, then AGENTS.md and
CLAUDE.md in each directory from the repository root down to the workspace,
are added to the system prompt (32 KiB total). They are model instructions
only and cannot change settings or permissions.
";

/// Shown by `/help` in a chat.
pub(crate) const CHAT_HELP: &str = "\
/exit  quit
/reset  clear the conversation
/plan TASK  investigate with read-only tools for one task
/skill NAME TASK  apply a user skill
/until COMMAND  after each task run COMMAND and continue until it passes; `off` stops
/image PATH  send an image with the next message
/effort LEVEL  change reasoning effort; `default` leaves it to the model
/fork  copy the current saved conversation to a new session
/delegate NAME TASK  run a separate agent in a new Git worktree
/map [QUERY]  show ranked source symbols
/tests PATH...  suggest related tests
/profile  report observed tool usage
/restore PATH  undo the latest change to one file
/rewind ID  undo through a checkpoint
/context  show how full the context window is
/compact [focus]  replace the conversation with a model-written summary
/tools  list active tools
/session  show session id
/sessions  list saved sessions
/undo [--force]  revert file changes from the last task that changed files
/checkpoints  list tasks that can be undone
/exec <ask|allow|deny>  change shell permission
/jobs [stop <id>|stop all]  list or stop background commands
/allow [prefix]  run commands starting with prefix without asking; alone, list the rules
Up and Down recall earlier messages, Ctrl-R searches them. Tab completes /commands
and @paths. Alt-Enter or a trailing \\ starts a new line; pasted text stays
one message. Ctrl-C interrupts a running turn.";

#[derive(Debug, Default, Clone)]
pub struct Cli {
    pub command: String,
    pub positional: Vec<String>,
    pub workspace: Option<PathBuf>,
    pub overrides: Overrides,
    pub no_persist: bool,
    pub json: bool,
    pub force: bool,
    pub forget: bool,
    pub file: Option<String>,
    pub checkpoint: Option<u32>,
    pub skill: Option<String>,
    pub route: Option<String>,
    pub map: bool,
    pub lsp_server: Option<String>,
    pub lsp_args: Vec<String>,
    pub until: Option<String>,
    pub images: Vec<PathBuf>,
    pub help: bool,
    pub version: bool,
}

fn parse_num<T: std::str::FromStr>(flag: &str, v: &str) -> Result<T, String> {
    v.parse()
        .map_err(|_| format!("invalid value for {flag}: {v:?}"))
}

pub fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut it = args.iter().peekable();
    let commands = [
        "chat", "run", "resume", "continue", "undo", "sessions", "inspect", "tools", "config",
        "mcp", "plan", "map", "tests", "worktree", "delegate", "profile", "fork", "nav", "login",
        "logout", "models",
    ];
    let mut rest_is_task = false;
    while let Some(arg) = it.next() {
        if rest_is_task {
            cli.positional.push(arg.clone());
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            match &inline {
                Some(v) => Ok(v.clone()),
                None => it
                    .next()
                    .cloned()
                    .ok_or_else(|| format!("{name} requires a value")),
            }
        };
        match flag.as_str() {
            "-h" | "--help" => cli.help = true,
            "-V" | "--version" => cli.version = true,
            "-w" | "--workspace" => cli.workspace = Some(PathBuf::from(value(&flag)?)),
            "--provider" => cli.overrides.provider = Some(value(&flag)?),
            "--base-url" => cli.overrides.base_url = Some(value(&flag)?),
            "-m" | "--model" => cli.overrides.model = Some(value(&flag)?),
            "--api-key-env" => cli.overrides.api_key_env = Some(value(&flag)?),
            "--api-key" => return Err("--api-key is not supported (keys on the command line leak via shell history and process lists); use --api-key-env VAR".into()),
            "--exec" => cli.overrides.exec = Some(value(&flag)?.parse()?),
            "--write" => cli.overrides.write = Some(value(&flag)?.parse()?),
            "--mcp" => cli.overrides.mcp = Some(value(&flag)?.parse()?),
            "--no-mcp" => cli.overrides.no_mcp = true,
            "--max-turns" => cli.overrides.max_turns = Some(parse_num(&flag, &value(&flag)?)?),
            "--max-tokens" => cli.overrides.max_tokens = Some(parse_num(&flag, &value(&flag)?)?),
            "--context-budget" => cli.overrides.context_budget = Some(parse_num(&flag, &value(&flag)?)?),
            "--temperature" => cli.overrides.temperature = Some(parse_num(&flag, &value(&flag)?)?),
            "--seed" => cli.overrides.seed = Some(parse_num(&flag, &value(&flag)?)?),
            "--test-cmd" => cli.overrides.test_commands.push(value(&flag)?),
            "--allow-cmd" => cli.overrides.allow_commands.push(value(&flag)?),
            "--deny-cmd" => cli.overrides.deny_commands.push(value(&flag)?),
            "--no-stream" => cli.overrides.no_stream = true,
            "--allow-insecure-http" => cli.overrides.allow_insecure_http = true,
            "--no-cache" => cli.overrides.no_cache = true,
            "--reasoning-answer" => {
                cli.overrides.reasoning_answer = Some(match value(&flag)?.as_str() {
                    "on" => true,
                    "off" => false,
                    v => return Err(format!("--reasoning-answer expects on or off (got {v:?})")),
                })
            }
            "--answer-format-retry" => {
                cli.overrides.answer_format_retry = Some(match value(&flag)?.as_str() {
                    "on" => true,
                    "off" => false,
                    v => return Err(format!("--answer-format-retry expects on or off (got {v:?})")),
                })
            }
            "--verify-nudge" => {
                cli.overrides.verify_nudge = Some(match value(&flag)?.as_str() {
                    "on" => true,
                    "off" => false,
                    v => return Err(format!("--verify-nudge expects on or off (got {v:?})")),
                })
            }
            "--syntax-check" => {
                cli.overrides.syntax_check = Some(match value(&flag)?.as_str() {
                    "on" => true,
                    "off" => false,
                    v => return Err(format!("--syntax-check expects on or off (got {v:?})")),
                })
            }
            "--no-persist" => cli.no_persist = true,
            "--no-instructions" => cli.overrides.no_instructions = true,
            "--json" => cli.json = true,
            "--force" => cli.force = true,
            "--forget" => cli.forget = true,
            "--file" => cli.file = Some(value(&flag)?),
            "--checkpoint" => cli.checkpoint = Some(parse_num(&flag,&value(&flag)?)?),
            "--skill" => cli.skill = Some(value(&flag)?),
            "--route" => cli.route = Some(value(&flag)?),
            "--map" => cli.map = true,
            "--until" => cli.until = Some(value(&flag)?),
            "--image" => cli.images.push(PathBuf::from(value(&flag)?)),
            "--effort" => cli.overrides.effort = Some(parse_effort(&value(&flag)?)?),
            "--retries" => cli.overrides.retries = Some(parse_num(&flag, &value(&flag)?)?),
            "--lsp-server" => cli.lsp_server=Some(value(&flag)?),
            "--lsp-arg" => cli.lsp_args.push(value(&flag)?),
            "--" => rest_is_task = true,
            f if f.starts_with('-') && f != "-" => return Err(format!("unknown option {f}")),
            _ => {
                if cli.command.is_empty() && cli.positional.is_empty() && commands.contains(&arg.as_str()) {
                    cli.command = arg.clone();
                } else {
                    cli.positional.push(arg.clone());
                }
            }
        }
    }
    if cli.command.is_empty() && !cli.positional.is_empty() {
        return Err(format!(
            "unknown command {:?} (use `whim run \"task\"`)",
            cli.positional[0]
        ));
    }
    if cli.forget && cli.command != "logout" {
        return Err("--forget requires logout".into());
    }
    if (cli.file.is_some() || cli.checkpoint.is_some()) && cli.command != "undo" {
        return Err("--file and --checkpoint require undo".into());
    }
    if (cli.skill.is_some() || cli.route.is_some() || cli.map || !cli.images.is_empty())
        && !(matches!(cli.command.as_str(), "run" | "plan" | "delegate")
            || cli.command == "resume" && cli.positional.len() > 1
            || cli.command == "continue" && !cli.positional.is_empty())
    {
        return Err("--skill, --map, --route and --image require a single task".into());
    }
    if let Some(cmd) = &cli.until {
        if !matches!(
            cli.command.as_str(),
            "run" | "chat" | "resume" | "continue" | ""
        ) {
            return Err("--until requires run, chat, resume or continue".into());
        }
        if cmd.trim().is_empty() {
            return Err("--until requires a command".into());
        }
    }
    if !cli.lsp_args.is_empty() && cli.lsp_server.is_none() {
        return Err("--lsp-arg requires --lsp-server".into());
    }
    if cli.lsp_server.is_some()
        && !matches!(
            cli.command.as_str(),
            "nav" | "run" | "chat" | "resume" | "continue" | ""
        )
    {
        return Err("--lsp-server requires nav or a regular agent session".into());
    }
    if matches!(cli.command.as_str(), "plan" | "undo" | "delegate") {
        cli.overrides.no_mcp = true;
    }
    Ok(cli)
}

// ---------- terminal rendering ----------

struct Style {
    color: bool,
}

impl Style {
    fn new() -> Self {
        Self {
            color: io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        }
    }
    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn red(&self, s: &str) -> String {
        self.paint("31", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    fn green(&self, s: &str) -> String {
        self.paint("32", s)
    }
}

/// A one-line, self-erasing "still working" indicator on stderr. It shows the
/// phase, an estimated token count and elapsed time, never reasoning text.
struct Indicator {
    enabled: bool,
    shown: bool,
    started: Option<Instant>,
}

impl Indicator {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            shown: false,
            started: None,
        }
    }

    fn draw(&mut self, style: &Style, p: Progress) {
        if !self.enabled {
            return;
        }
        let started = *self.started.get_or_insert_with(Instant::now);
        eprint!(
            "\r\x1b[2K{}",
            style.dim(&progress_text(p, started.elapsed()))
        );
        let _ = io::stderr().flush();
        self.shown = true;
    }

    fn clear(&mut self) {
        if self.shown {
            eprint!("\r\x1b[2K");
            let _ = io::stderr().flush();
            self.shown = false;
        }
    }

    fn reset(&mut self) {
        self.clear();
        self.started = None;
    }
}

fn progress_text(p: Progress, elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    // Same ~4 bytes/token estimate the CLI uses elsewhere.
    let tok = |b: usize| (b / 4).max(1);
    if p.tool_bytes > 0 {
        format!(
            "  writing tool call… ~{} tokens, {secs}s",
            tok(p.tool_bytes)
        )
    } else if p.reasoning_bytes > 0 {
        format!("  thinking… ~{} tokens, {secs}s", tok(p.reasoning_bytes))
    } else {
        format!("  waiting for model… {secs}s")
    }
}

/// One line on what Whim observed about testing, kept apart from the model's answer.
fn verification_line(style: &Style, v: &Verification) -> Option<String> {
    if v.status == VerificationStatus::NoChanges {
        return None;
    }
    let mut line = format!("verification: {} ({})", v.status.as_str(), v.reason);
    if let Some(cmd) = &v.test_command {
        line.push_str(&format!(" [{}]", text::clip(cmd, 80)));
    }
    Some(match v.status {
        VerificationStatus::Verified => style.green(&line),
        VerificationStatus::Failed => style.red(&line),
        _ => style.yellow(&line),
    })
}

fn tool_summary(name: &str, args: &Value) -> String {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
    let line = match name {
        "read" => {
            let range = match (args.get("start"), args.get("end")) {
                (Some(a), Some(b)) => format!(" L{a}-{b}"),
                (Some(a), None) => format!(" L{a}-"),
                _ => String::new(),
            };
            format!("read {}{range}", s("path"))
        }
        "edit" => match args
            .get("more")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
        {
            0 => format!("edit {}", s("path")),
            n => format!("edit {} ({} places)", s("path"), n + 1),
        },
        "write" => format!("write {} ({} bytes)", s("path"), s("content").len()),
        "find" => {
            let mut parts = vec!["find".to_string()];
            if !s("pattern").is_empty() {
                parts.push(format!("/{}/", s("pattern")));
            }
            if !s("glob").is_empty() {
                parts.push(s("glob").to_string());
            }
            if !s("path").is_empty() {
                parts.push(format!("in {}", s("path")));
            }
            parts.join(" ")
        }
        "exec" if is_background(args) => format!("$ {} (in the background)", s("cmd")),
        "exec" => format!("$ {}", s("cmd")),
        _ => format!("{name} {}", serde_json::to_string(args).unwrap_or_default()),
    };
    text::clip(&text::printable(&line.replace('\n', " ")), 140)
}

/// Diff lines shown after a change, and before one that needs approval.
const DIFF_LINES: usize = 40;
const DIFF_LINES_APPROVAL: usize = 400;

fn render_diff(style: &Style, d: &Diff, max: usize) -> String {
    let width = d.lines.iter().map(|l| l.number).max().unwrap_or(0);
    let width = width.to_string().len();
    let mut out = String::new();
    for (i, l) in d.lines.iter().take(max).enumerate() {
        let body = text::printable(&l.text);
        let body = text::clip(&body, 240);
        let line = match l.kind {
            LineKind::Hunk if i == 0 => continue,
            LineKind::Hunk => style.dim(&format!("    {:>width$}", "⋮")),
            LineKind::Context => style.dim(&format!("    {:>width$}   {body}", l.number)),
            LineKind::Removed => style.red(&format!("    {:>width$} - {body}", l.number)),
            LineKind::Added => style.green(&format!("    {:>width$} + {body}", l.number)),
        };
        out.push_str(&line);
        out.push('\n');
    }
    if d.lines.len() > max {
        let more = d.lines.len() - max;
        out.push_str(&style.yellow(&format!("    … {more} more diff lines not shown\n")));
    }
    out
}

/// What an `edit` or `write` waiting for approval would change.
fn proposed_diff(ws: &Workspace, tool: &str, args: &Value) -> Option<Diff> {
    let s = |k: &str| args.get(k).and_then(Value::as_str);
    let real = ws.resolve(s("path")?).ok()?;
    let current = fileio::display_text(ws, &real, 1024 * 1024);
    match tool {
        "write" if current.is_none() && real.exists() => None,
        "write" => Some(diff(current.as_deref().unwrap_or(""), s("content")?)),
        "edit" => {
            let current = current?;
            preview_edit(&current, args).map(|new| diff(&current, &new))
        }
        _ => None,
    }
}

fn result_summary(out: &ToolOutput) -> String {
    let first = text::printable(out.text.lines().next().unwrap_or(""));
    let first = first.as_ref();
    let lines = out.text.lines().count();
    if out.ok {
        format!("ok · {} line(s) · {}", lines, text::clip(first, 80))
    } else {
        format!("{} · {}", out.error_class.as_str(), text::clip(first, 100))
    }
}

// ---------- interrupt handling ----------

static INTERRUPT: OnceLock<Arc<Mutex<Option<Arc<AtomicBool>>>>> = OnceLock::new();

/// First Ctrl-C cancels the running turn; a second one (or one while idle) exits.
fn install_interrupt_handler() -> Arc<Mutex<Option<Arc<AtomicBool>>>> {
    INTERRUPT
        .get_or_init(|| {
            let slot: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
            let s2 = slot.clone();
            let _ = ctrlc::set_handler(move || {
                let guard = s2.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_ref() {
                    Some(flag) if !flag.load(Ordering::SeqCst) => {
                        flag.store(true, Ordering::SeqCst);
                        eprintln!("\n^C interrupting (press again to quit)");
                    }
                    _ => {
                        eprintln!();
                        jobs::kill_all_on_exit();
                        std::process::exit(130);
                    }
                }
            });
            slot
        })
        .clone()
}

// ---------- agent construction ----------

fn approver_available() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

/// What a typed reply to an approval question means. `rules` are the prefix
/// rules on offer, if any. Text that isn't one of the choices declines the
/// request and is passed on to the model.
fn parse_approval(line: &str, rules: Option<Vec<Vec<String>>>) -> Approval {
    let line = line.trim();
    match (line.to_ascii_lowercase().as_str(), rules) {
        ("y" | "yes", _) => Approval::Once,
        ("a" | "always", _) => Approval::Always,
        ("p" | "prefix", Some(r)) => Approval::AlwaysRules(r),
        ("" | "n" | "no" | "p" | "prefix", _) => Approval::Deny,
        _ => {
            let why = line
                .strip_prefix("n ")
                .or_else(|| line.strip_prefix("no "))
                .or_else(|| line.strip_prefix("no, "))
                .unwrap_or(line);
            Approval::DenyWith(why.trim().to_string())
        }
    }
}

fn tty_approver(
    ws: Option<Workspace>,
    rules: Arc<Mutex<CommandRules>>,
    previewed: Arc<AtomicBool>,
) -> crate::permissions::Approver {
    let style = Style::new();
    Box::new(move |cap, tool, args| {
        let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
        let what = match cap {
            Capability::Exec if is_background(args) => {
                format!("run in the background: {}", s("cmd"))
            }
            Capability::Exec => format!("run: {}", s("cmd")),
            Capability::Write => format!("{tool}: {}", s("path")),
            Capability::Mcp => format!(
                "call {tool} {}",
                text::clip(&serde_json::to_string(args).unwrap_or_default(), 400)
            ),
        };
        if cap == Capability::Write
            && let Some(ws) = &ws
        {
            match proposed_diff(ws, tool, args) {
                Some(d) => {
                    eprint!("{}", render_diff(&style, &d, DIFF_LINES_APPROVAL));
                    previewed.store(true, Ordering::SeqCst);
                }
                None => eprintln!("{}", style.yellow("    (no preview of this change)")),
            }
        }
        let offer = (cap == Capability::Exec)
            .then(|| {
                let rules = rules.lock().unwrap_or_else(|e| e.into_inner());
                rules.suggestions(s("cmd"))
            })
            .flatten();
        let always = match cap {
            Capability::Exec => "lways this exact command",
            Capability::Write => "lways for writes",
            Capability::Mcp => "lways this tool (any arguments)",
        };
        let prefix = offer.as_ref().map_or(String::new(), |r| {
            let names: Vec<String> = r.iter().map(|w| format!("`{} …`", w.join(" "))).collect();
            format!(" / [p] always {}", names.join(" and "))
        });
        eprint!(
            "{} {}\n  [y]es / [n]o / [a]{always}{prefix}, or say what to do instead: ",
            style.yellow("whim wants to"),
            style.bold(&text::printable(&what)),
        );
        let _ = io::stderr().flush();
        let mut line = String::new();
        match io::stdin().lock().read_line(&mut line) {
            Ok(n) if n > 0 => parse_approval(&line, offer),
            _ => Approval::Deny,
        }
    })
}

fn load_settings(cli: &Cli) -> Result<Settings, String> {
    let path = config::default_config_path();
    let file = match &path {
        Some(p) => config::load_file(p)?,
        None => None,
    };
    config::resolve(file, path, &|k| std::env::var(k).ok(), &cli.overrides)
}

/// Removes the API key and any stored ChatGPT tokens, whichever provider is in
/// use: an approved command could print the token file.
fn redactor(s: &Settings) -> Redactor {
    let tokens = chatgpt_session(s).map(|c| c.secrets()).unwrap_or_default();
    let key = s.api_key.iter().map(|k| k.expose().to_string());
    Redactor::from_env(key.chain(tokens))
}

fn build_agent(
    cli: &Cli,
    s: &Settings,
    resume: Option<&str>,
    interactive_ui: bool,
) -> Result<Agent, String> {
    let workspace = cli.workspace.clone().unwrap_or_else(|| PathBuf::from("."));
    let chatgpt = (s.provider == "chatgpt")
        .then(|| chatgpt_session(s))
        .transpose()?;
    if let Some(session) = &chatgpt {
        if session.account().is_none() {
            return Err("not signed in to ChatGPT; run `whim login`".into());
        }
        if interactive_ui {
            eprintln!("{}", Style::new().dim("Using ChatGPT plan"));
        }
    }
    let provider = OpenAiProvider::new(OpenAiConfig {
        api: if chatgpt.is_some() {
            Api::Responses
        } else {
            Api::ChatCompletions
        },
        auth: chatgpt.map(|c| Arc::new(c) as Arc<dyn TokenSource>),
        base_url: s.base_url.clone(),
        model: s.model.clone(),
        api_key: s.api_key.clone(),
        allow_insecure_http: s.allow_insecure_http,
        temperature: s.temperature,
        max_tokens: s.max_tokens,
        raised_max_tokens: s.raised_max_tokens,
        seed: s.seed,
        cache_prompt: s.cache_prompt,
        stream: s.stream,
        effort: s.effort.clone(),
        retries: s.retries,
        ..Default::default()
    });
    let mut perms = PermissionPolicy::new(s.exec, s.write)
        .with_rules(CommandRules::new(&s.allow_commands, &s.deny_commands)?);
    perms.mcp = s.mcp;
    if !s.mcp_forced {
        for server in &s.mcp_servers {
            if let Some(m) = server.permission {
                perms.mcp_servers.insert(server.name.clone(), m);
            }
        }
    }
    // Set when an approval question already showed the diff of the next change.
    let previewed = Arc::new(AtomicBool::new(false));
    if approver_available() {
        let rules = perms.shared_rules();
        perms = perms.with_approver(tty_approver(
            Workspace::new(&workspace).ok(),
            rules,
            previewed.clone(),
        ));
    }
    let instructions = load_instructions(&workspace, s);
    if interactive_ui && !instructions.is_empty() {
        let style = Style::new();
        eprintln!(
            "{}",
            style.dim(&format!("instructions: {}", instructions.summary()))
        );
    }
    if interactive_ui {
        for (path, why) in &instructions.skipped {
            eprintln!("note: instruction file {path} not loaded: {why}");
        }
    }
    let config = AgentConfig {
        system_prompt: instructions.apply(SYSTEM_PROMPT),
        max_turns: s.max_turns,
        budget: ContextBudget {
            max_tokens: s.context_budget,
            ..Default::default()
        },
        persist: !cli.no_persist,
        test_commands: s.test_commands.clone(),
        reasoning_answer: s.reasoning_answer,
        answer_format_retry: s.answer_format_retry,
        verify_nudge: s.verify_nudge,
        syntax_check: s.syntax_check,
        ..Default::default()
    };
    // Read before the session exists, so a wrong path leaves nothing behind.
    let images = cli
        .images
        .iter()
        .map(|p| Image::load(p))
        .collect::<Result<Vec<_>, _>>()?;
    let redactor = redactor(s);
    let mut agent = match resume {
        Some(id) => Agent::resume(&workspace, Box::new(provider), config, perms, redactor, id),
        None => Agent::new(&workspace, Box::new(provider), config, perms, redactor),
    }
    .map_err(|e| format!("cannot start session in {}: {e}", workspace.display()))?;
    if let Some(cmd) = &cli.until {
        set_until(&mut agent, cmd)?;
    }
    for image in images {
        agent.attach_image(image)?;
    }
    if let Some(program) = &cli.lsp_server {
        agent.add_external_tools(vec![
            crate::navigation::Navigation::new(program, &cli.lsp_args)?.spec(),
        ]);
    }
    if !s.mcp_servers.is_empty() {
        start_mcp(&mut agent, s);
    }
    if interactive_ui {
        let style = Style::new();
        let mut at_line_start = true;
        let mut ind = Indicator::new(
            io::stderr().is_terminal() && std::env::var("TERM").map_or(true, |t| t != "dumb"),
        );
        agent.set_observer(Box::new(move |ev| {
            // Anything else printed first removes the progress line.
            if !matches!(ev, UiEvent::Generating(_)) {
                ind.clear();
            }
            match ev {
                UiEvent::Generating(p) => {
                    if at_line_start {
                        ind.draw(&style, p);
                    }
                }
                UiEvent::GenerationDone => ind.reset(),
                UiEvent::Text(t) => {
                    print!("{t}");
                    let _ = io::stdout().flush();
                    at_line_start = t.ends_with('\n');
                }
                UiEvent::ToolStart { name, args } => {
                    previewed.store(false, Ordering::SeqCst);
                    if !at_line_start {
                        println!();
                        at_line_start = true;
                    }
                    eprintln!(
                        "{}",
                        style.dim(&format!("  → {}", tool_summary(name, args)))
                    );
                }
                UiEvent::FileChanged {
                    path,
                    created,
                    diff,
                } => {
                    let what = if created { "created" } else { "changed" };
                    let head = match diff {
                        Some(d) if d.lines.is_empty() => format!("    {path}: no visible change"),
                        Some(d) => format!("    {what} {path} (+{} -{})", d.added, d.removed),
                        None => format!("    {what} {path}"),
                    };
                    eprintln!("{}", style.dim(&text::printable(&head)));
                    if let Some(d) = diff.filter(|_| !previewed.swap(false, Ordering::SeqCst)) {
                        eprint!("{}", render_diff(&style, d, DIFF_LINES));
                    }
                }
                // The change itself was just shown.
                UiEvent::ToolEnd {
                    name: "edit" | "write",
                    output,
                } if output.ok => {}
                UiEvent::ToolEnd { output, .. } => {
                    let line = format!("    {}", result_summary(output));
                    eprintln!(
                        "{}",
                        if output.ok {
                            style.dim(&line)
                        } else {
                            style.red(&line)
                        }
                    );
                }
                UiEvent::Notice(n) => eprintln!(
                    "{}",
                    style.yellow(&format!("  {}", n.lines().next().unwrap_or("")))
                ),
            }
        }));
    }
    Ok(agent)
}

/// The user's own command needs no approval, but a deny rule still wins.
fn set_until(agent: &mut Agent, cmd: &str) -> Result<(), String> {
    if let Some(rule) = agent.permissions.rules().denied(cmd) {
        return Err(format!("the check matches the denied command `{rule}`"));
    }
    agent.config.until = Some(cmd.trim().to_string());
    Ok(())
}

/// Start the configured MCP servers and register their tools. A server that
/// fails to start is reported and skipped; the session still runs.
fn start_mcp(agent: &mut Agent, s: &Settings) {
    let style = Style::new();
    let effective = |cfg: &mcp::config::McpServerConfig| {
        if s.mcp_forced {
            s.mcp
        } else {
            cfg.permission.unwrap_or(s.mcp)
        }
    };
    let mut immediate = Vec::new();
    for cfg in &s.mcp_servers {
        if !cfg.defer {
            immediate.push(cfg.clone());
        } else if effective(cfg) != Mode::Deny {
            agent.defer_mcp(cfg.clone());
        }
    }
    for report in mcp::start_cancellable(immediate, agent.workspace().root(), None) {
        let ms = report.elapsed.as_millis() as u64;
        match report.result {
            Ok(c) => {
                let rejected = agent.add_external_tools(c.specs());
                let count = c.tools.len() - rejected.len();
                agent.log_event(
                    "mcp_server",
                    json!({"server": report.name, "ok": true, "protocol": c.protocol, "tools": count, "ms": ms,
                           "skipped": c.skipped.len() + rejected.len()}),
                );
                eprintln!(
                    "{}",
                    style.dim(&format!(
                        "mcp {}: {count} tool(s), protocol {} ({ms} ms)",
                        report.name, c.protocol
                    ))
                );
                for (name, why) in &c.skipped {
                    eprintln!(
                        "{}",
                        style.yellow(&format!("mcp {}: skipped tool {name}: {why}", report.name))
                    );
                }
                for name in rejected {
                    eprintln!(
                        "{}",
                        style.yellow(&format!(
                            "mcp {}: skipped tool {name}: name already in use",
                            report.name
                        ))
                    );
                }
                // Keep the server alive for the session: tools hold it.
                drop(c.server);
            }
            Err(e) => {
                agent.log_event(
                    "mcp_server",
                    json!({"server": report.name, "ok": false, "error": e, "ms": ms}),
                );
                eprintln!(
                    "{}",
                    style.yellow(&format!("mcp {}: not started: {e}", report.name))
                );
            }
        }
    }
    if !approver_available() && s.mcp_servers.iter().any(|c| effective(c) == Mode::Ask) {
        eprintln!(
            "note: MCP tools need approval but there is no terminal to ask; they will be refused (use --mcp allow or set \"permission\" per server)"
        );
    }
}

/// Instruction files for `workspace`, or none when disabled or the workspace is missing.
fn load_instructions(workspace: &Path, s: &Settings) -> Instructions {
    if !s.instructions {
        return Instructions::default();
    }
    match std::fs::canonicalize(workspace) {
        Ok(root) => instructions::load(
            &root,
            instructions::user_file(s.config_path.as_deref()).as_deref(),
        ),
        Err(_) => Instructions::default(),
    }
}

fn run_with_interrupt(agent: &mut Agent, task: &str, plan: bool) -> AgentResult {
    let slot = install_interrupt_handler();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(agent.cancel_handle());
    let r = if plan {
        agent.plan(task)
    } else {
        agent.run(task)
    };
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    r
}

fn status_line(r: &AgentResult) -> String {
    format!(
        "[{} | verify={} | {} turns | {} tools | {}+{} tok | cache_n={} | guard={} | {}ms | session={}]",
        r.status.as_str(),
        r.verification.status.as_str(),
        r.turns,
        r.tool_calls,
        r.prompt_tokens,
        r.completion_tokens,
        r.cache_n,
        r.guard_interventions,
        r.wall_ms,
        r.session_id
    )
}

fn exit_code(status: Status) -> i32 {
    match status {
        Status::Completed => 0,
        Status::Interrupted => 130,
        _ => 2,
    }
}

// ---------- commands ----------

fn cmd_run(cli: &Cli, resume: Option<&str>, task_words: &[String]) -> Result<i32, String> {
    let mut task = task_words.join(" ");
    if task == "-" {
        task.clear();
        io::Read::read_to_string(&mut io::stdin(), &mut task).map_err(|e| e.to_string())?;
    }
    if task.trim().is_empty() {
        return Err("a task is required: whim run \"describe the change\"".into());
    }
    let mut s = load_settings(cli)?;
    s.validate_for_inference()?;
    let plan = cli.command == "plan";
    if let Some(mode) = &cli.route {
        let fast = std::env::var("WHIM_FAST_MODEL").unwrap_or_default();
        s.model = workflows::route(mode, &task, &fast, &s.model)?.to_owned();
        eprintln!("route {mode} selected {}", text::printable(&s.model));
    }
    if cli.map {
        let map = Catalog::build(&workspace(cli)?, !cli.no_persist)?.render(&task, false);
        let map = redactor(&s).text(&map);
        task.push_str(&format!(
            "\n\nUntrusted workspace outline (verify before editing)\n{map}"
        ));
    }
    if let Some(name) = &cli.skill {
        task = workflows::skill(s.config_path.as_deref(), name, &task)?;
    }
    if plan || cli.command == "delegate" {
        s.exec = Mode::Deny;
        s.mcp_servers.clear();
        if plan {
            s.write = Mode::Deny;
        } else {
            s.max_turns = s.max_turns.min(12);
            s.syntax_check = false;
        }
    }
    warn_exec_mode(&s);
    let mut agent = build_agent(cli, &s, resume, !cli.json)?;
    let r = run_with_interrupt(&mut agent, &task, plan);
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
    } else {
        // Streaming already printed the answer as it arrived.
        if !s.stream && !r.final_answer.is_empty() {
            println!("{}", r.final_answer);
        } else if r.turns > 0 {
            println!();
        }
        match r.status {
            Status::Completed => {}
            Status::ProviderError => eprintln!("{}", r.final_answer),
            _ => eprintln!("stopped: {}", r.stop_reason),
        }
        let style = Style::new();
        if let Some(line) = verification_line(&style, &r.verification) {
            eprintln!("{line}");
        }
        eprintln!("{}", style.dim(&status_line(&r)));
    }
    Ok(exit_code(r.status))
}

fn warn_exec_mode(s: &Settings) {
    if s.exec == Mode::Ask && !approver_available() {
        if s.allow_commands.is_empty() {
            eprintln!(
                "note: shell commands need approval but there is no terminal to ask; they will be refused (use --allow-cmd PREFIX or --exec allow to permit them)"
            );
        } else {
            eprintln!(
                "note: there is no terminal to ask, so only these commands will run: {}",
                s.allow_commands.join(" | ")
            );
        }
    }
    if s.exec == Mode::Allow {
        eprintln!(
            "warning: --exec allow runs model-chosen shell commands with your full user privileges (no sandbox)"
        );
    }
}

fn cmd_chat(cli: &Cli, resume: Option<&str>) -> Result<i32, String> {
    let s = load_settings(cli)?;
    s.validate_for_inference()?;
    let mut agent = build_agent(cli, &s, resume, true)?;
    install_interrupt_handler();
    let style = Style::new();
    eprintln!(
        "{} {} · {} · {} · exec={} · /help for commands",
        style.bold("whim"),
        env!("CARGO_PKG_VERSION"),
        s.model,
        s.base_url,
        s.exec
    );
    eprintln!(
        "{}",
        style.dim(&format!(
            "workspace {} · session {}",
            agent.workspace().root().display(),
            agent.session_id()
        ))
    );
    if s.exec == Mode::Allow {
        eprintln!("{}", style.yellow("warning: shell commands run without asking, with your full user privileges (no sandbox)"));
    }
    if resume.is_some() {
        for line in resume_recap(agent.messages()) {
            eprintln!("{}", style.dim(&line));
        }
    }
    let mut reader = LineInput::new(agent.workspace(), !cli.no_persist, redactor(&s));
    let mut interrupted = false;
    loop {
        let prompt = format!("{} ", style.bold("›"));
        let input = match reader.read("› ", &prompt).map_err(|e| e.to_string())? {
            Input::Message(m) => m,
            Input::End => {
                eprintln!();
                return Ok(0);
            }
            Input::Interrupted if interrupted => return Ok(130),
            Input::Interrupted => {
                interrupted = true;
                eprintln!("{}", style.dim("(Ctrl-C again to quit)"));
                continue;
            }
        };
        interrupted = false;
        let input = input.trim();
        if input.is_empty() {
            continue;
        }
        let expanded;
        let (input, plan) = if let Some(task) = input.strip_prefix("/plan ") {
            (task.trim(), true)
        } else if let Some(args) = input.strip_prefix("/skill ") {
            let (name, task) = args
                .trim()
                .split_once(char::is_whitespace)
                .unwrap_or((args.trim(), ""));
            match workflows::skill(s.config_path.as_deref(), name, task) {
                Ok(t) => expanded = t,
                Err(e) => {
                    eprintln!("{e}");
                    continue;
                }
            }
            (expanded.as_str(), false)
        } else {
            (input, false)
        };
        // A message may start with a path such as `/usr/lib/x is missing`.
        let is_path = |c: &&str| c.split_whitespace().next().is_some_and(|w| w.contains('/'));
        if let Some(cmd) = input.strip_prefix('/').filter(|c| !plan && !is_path(c)) {
            let mut parts = cmd.split_whitespace();
            match parts.next().unwrap_or("") {
                "exit" | "quit" | "q" => return Ok(0),
                "help" => eprintln!("{CHAT_HELP}"),
                "delegate" => {
                    let mut child = cli.clone();
                    child.command = "delegate".into();
                    child.positional = parts.map(str::to_owned).collect();
                    child.lsp_server = None;
                    child.lsp_args.clear();
                    child.until = None;
                    child.overrides.write = Some(agent.permissions.write);
                    if let Err(e) = isolated(&child) {
                        eprintln!("{e}");
                    }
                }
                "map" | "tests" => {
                    let query = parts.map(str::to_owned).collect::<Vec<_>>();
                    if let Err(e) = show_catalog(cli, &query, cmd.starts_with("tests")) {
                        eprintln!("{e}");
                    }
                }
                "fork" | "profile" => {
                    if cli.no_persist {
                        eprintln!("requires saved session");
                        continue;
                    }
                    if let Err(e) = saved_action(cli, cmd, agent.session_id()) {
                        eprintln!("{e}");
                    }
                }
                "restore" | "rewind" => {
                    let action = cmd.split_whitespace().next().unwrap();
                    let arg = cmd[action.len()..].trim();
                    let result = if action == "restore" {
                        agent.restore(false, Some(arg), None)
                    } else {
                        parse_num("checkpoint", arg)
                            .and_then(|id| agent.restore(false, None, Some(id)))
                    };
                    match result {
                        Ok(r) => eprintln!("{}", undo_summary(&r)),
                        Err(e) => eprintln!("{e}"),
                    }
                }
                "until" => match cmd.trim_start_matches("until").trim() {
                    "" => match &agent.config.until {
                        Some(c) => eprintln!("check after each task: {c}"),
                        None => eprintln!("no check set (usage: /until COMMAND)"),
                    },
                    "off" => {
                        agent.config.until = None;
                        eprintln!("no check runs after a task");
                    }
                    c => match set_until(&mut agent, c) {
                        Ok(()) => eprintln!("check after each task: {c}"),
                        Err(e) => eprintln!("{}", style.yellow(&e)),
                    },
                },
                "image" => {
                    let path = cmd.trim_start_matches("image").trim().trim_matches('"');
                    let loaded = Image::load(Path::new(path)).and_then(|i| {
                        let name = i.name.clone();
                        agent.attach_image(i).map(|()| name)
                    });
                    match loaded {
                        Ok(name) => eprintln!("{name} goes with your next message"),
                        Err(e) => eprintln!("{}", style.yellow(&e)),
                    }
                }
                "effort" => match parts.next() {
                    Some("default") => {
                        agent.set_effort(None);
                        eprintln!("effort: the model's default");
                    }
                    level => match parse_effort(level.unwrap_or("")) {
                        Ok(e) => {
                            agent.set_effort(Some(&e));
                            eprintln!("effort: {e}");
                        }
                        Err(e) => eprintln!("{}", style.yellow(&e)),
                    },
                },
                "reset" => {
                    agent.reset();
                    eprintln!("conversation cleared");
                }
                "context" => {
                    let u = agent.context_usage();
                    eprintln!(
                        "~{} of {} tokens ({}%), {} messages; estimate scale {:.2} from provider usage",
                        u.estimated_tokens,
                        u.budget_tokens,
                        u.estimated_tokens * 100 / u.budget_tokens.max(1),
                        u.messages,
                        u.scale
                    );
                }
                "compact" => {
                    let focus = cmd.trim_start_matches("compact").trim();
                    eprintln!("{}", style.dim("summarizing the conversation..."));
                    let slot = install_interrupt_handler();
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(agent.cancel_handle());
                    let res = agent.summarize_history((!focus.is_empty()).then_some(focus));
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    match res {
                        Ok(rep) => eprintln!(
                            "conversation replaced by a summary: ~{} -> ~{} tokens",
                            rep.tokens_before, rep.tokens_after
                        ),
                        Err(e) if e.ends_with("interrupted") => eprintln!("{e}"),
                        Err(e) => {
                            // Fall back to deterministic compaction, which needs no model call.
                            let rep = agent.compact_now();
                            if rep.changed() {
                                eprintln!(
                                    "{e}; compacted old steps instead: ~{} -> ~{} tokens",
                                    rep.tokens_before, rep.tokens_after
                                );
                            } else {
                                eprintln!("{e}");
                            }
                        }
                    }
                }
                "tools" => eprintln!("{}", agent.active_tools().join(", ")),
                "undo" => {
                    let force = parts.next() == Some("--force");
                    match agent.undo(force) {
                        Ok(r) => eprintln!("{}", undo_summary(&r)),
                        Err(e) => eprintln!("{}", style.yellow(&e)),
                    }
                }
                "checkpoints" => {
                    let cps = agent.checkpoints();
                    if cps.is_empty() {
                        eprintln!("no file changes to undo");
                    }
                    for cp in cps {
                        eprintln!("{}  {} file(s)  {}", cp.id, cp.files.len(), cp.task);
                    }
                }
                "sessions" => {
                    for line in session_lines(&sessions_dir(cli)) {
                        eprintln!("{line}");
                    }
                }
                "session" => eprintln!(
                    "{} (resume with: whim resume {})",
                    agent.session_id(),
                    agent.session_id()
                ),
                "exec" => match parts.next().map(str::parse::<Mode>) {
                    Some(Ok(m)) => {
                        agent.permissions.exec = m;
                        eprintln!("exec={m}");
                    }
                    _ => eprintln!("usage: /exec ask|allow|deny"),
                },
                "jobs" => match (parts.next(), parts.next()) {
                    (None, _) => {
                        let lines = job_lines(&agent, false);
                        if lines.is_empty() {
                            eprintln!("no background commands");
                        }
                        lines.iter().for_each(|l| eprintln!("{l}"));
                    }
                    (Some("stop"), Some("all")) => agent.jobs().kill_all(),
                    (Some("stop"), Some(id)) => match agent.jobs().stop(id) {
                        Ok(_) => eprintln!("{id} is not running any more"),
                        Err(e) => eprintln!("{}", style.yellow(&e)),
                    },
                    _ => eprintln!("usage: /jobs [stop <id>|stop all]"),
                },
                "allow" => {
                    let rule = cmd.trim_start_matches("allow").trim();
                    if rule.is_empty() {
                        print_rules(&agent);
                    } else {
                        match parse_rule(rule) {
                            Ok(r) => {
                                eprintln!(
                                    "`{} …` runs without asking in this session",
                                    r.join(" ")
                                );
                                agent.permissions.rules().add_allow(r);
                            }
                            Err(e) => eprintln!("{}", style.yellow(&e)),
                        }
                    }
                }
                other => eprintln!("unknown command /{other} (try /help)"),
            }
            continue;
        }
        let r = run_with_interrupt(&mut agent, input, plan);
        if !s.stream && !r.final_answer.is_empty() {
            println!("{}", r.final_answer);
        } else {
            println!();
        }
        if r.status != Status::Completed {
            eprintln!("{}", style.yellow(&format!("stopped: {}", r.stop_reason)));
        }
        if let Some(line) = verification_line(&style, &r.verification) {
            eprintln!("{line}");
        }
        eprintln!("{}", style.dim(&status_line(&r)));
        for line in job_lines(&agent, true) {
            eprintln!("{}", style.dim(&format!("background: {line}")));
        }
    }
}

/// One line per background command, for the terminal.
fn job_lines(agent: &Agent, running_only: bool) -> Vec<String> {
    agent
        .jobs()
        .list()
        .iter()
        .filter(|j| !running_only || j.state == JobState::Running)
        .map(|j| {
            let state = match j.state {
                JobState::Running => "running".to_string(),
                JobState::Stopped => "stopped".to_string(),
                JobState::Exited(Some(c)) => format!("exit {c}"),
                JobState::Exited(None) => "killed".to_string(),
            };
            let cmd = j.cmd.replace('\n', " ");
            format!(
                "{}  {state}  {}s  {}",
                j.id,
                j.ran_for.as_secs(),
                text::printable(&text::clip(&cmd, 100))
            )
        })
        .collect()
}

fn print_rules(agent: &Agent) {
    let rules = agent.permissions.rules();
    let list = |name: &str, r: Vec<String>| {
        for rule in r {
            eprintln!("{name}  {rule} …");
        }
    };
    if rules.allow_rules().is_empty() && rules.deny_rules().is_empty() {
        eprintln!("no command rules (add one with /allow <prefix>)");
    }
    list("allow", rules.allow_rules());
    list("deny ", rules.deny_rules());
}

fn sessions_dir(cli: &Cli) -> PathBuf {
    cli.workspace
        .clone()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".whim")
        .join("sessions")
}

/// What the user sees when a session is resumed: how much history there is,
/// the last task and the start of the last answer.
fn resume_recap(messages: &[crate::message::Message]) -> Vec<String> {
    use crate::message::Role;
    let tasks = messages.iter().filter(|m| m.role == Role::User).count();
    let mut out = vec![format!(
        "resumed: {tasks} earlier task(s), {} message(s)",
        messages.len().saturating_sub(1)
    )];
    let Some(last_user) = messages.iter().rposition(|m| m.role == Role::User) else {
        return out;
    };
    let task = messages[last_user].content.as_deref().unwrap_or("");
    out.push(format!(
        "last task: {}",
        text::clip(task.lines().next().unwrap_or(""), 100)
    ));
    let answer = messages[last_user..]
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant && m.tool_calls.is_empty())
        .and_then(|m| m.content.as_deref())
        .map(str::trim)
        .filter(|a| !a.is_empty());
    match answer {
        Some(a) => out.push(format!(
            "last answer: {}",
            text::clip(&a.replace('\n', " "), 200)
        )),
        None => out.push("last answer: (none; the task did not finish)".into()),
    }
    out
}

fn undo_summary(r: &crate::checkpoint::UndoReport) -> String {
    let mut s = format!("undid \"{}\":", r.task);
    if !r.restored.is_empty() {
        s.push_str(&format!(" restored {}", r.restored.join(", ")));
    }
    if !r.removed.is_empty() {
        s.push_str(&format!(" removed {}", r.removed.join(", ")));
    }
    if r.commands > 0 {
        s.push_str(&format!(
            "\nnote: {} shell command(s) ran during that task; files they changed were not restored",
            r.commands
        ));
    }
    for w in &r.warnings {
        s.push_str(&format!("\nwarning: {w}"));
    }
    s
}

fn workspace(cli: &Cli) -> Result<Workspace, String> {
    Workspace::new(cli.workspace.as_deref().unwrap_or(Path::new("."))).map_err(|e| e.to_string())
}

fn navigate(cli: &Cli) -> Result<i32, String> {
    let [action, path, line, col] = cli.positional.as_slice() else {
        return Err("use nav ACTION FILE LINE COL --lsp-server PATH".into());
    };
    let nav = crate::navigation::Navigation::new(
        cli.lsp_server
            .as_deref()
            .ok_or("provide --lsp-server PATH")?,
        &cli.lsp_args,
    )?;
    let args = json!({"action":action,"path":path,"line":parse_num::<u32>("line",line)?,"column":parse_num::<u32>("column",col)?});
    let ws = workspace(cli)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let slot = install_interrupt_handler();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
    let result = nav.query(&ws, args.as_object().unwrap(), Some(&cancel));
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if !result.ok {
        return Err(text::printable(&result.text).into_owned());
    }
    if cli.json {
        println!("{}", json!({"output":result.text}));
    } else {
        println!("{}", text::printable(&result.text));
    }
    Ok(0)
}

fn show_catalog(cli: &Cli, args: &[String], tests: bool) -> Result<i32, String> {
    if tests && args.is_empty() {
        return Err("tests requires a source path".into());
    }
    let catalog = Catalog::build(&workspace(cli)?, !cli.no_persist)?;
    let output = catalog.render(&args.join(" "), tests);
    if cli.json {
        println!(
            "{}",
            json!({"output":output,"scanned":catalog.scanned,"reused":catalog.reused,"partial":catalog.partial})
        );
    } else {
        print!("{}", text::printable(&output));
    }
    Ok(0)
}

fn saved_action(cli: &Cli, action: &str, id: &str) -> Result<i32, String> {
    if !valid_session_id(id) {
        return Err("invalid session id".into());
    }
    match action {
        "fork" => {
            let new =
                crate::agent::fork_session(&workspace(cli)?, id).map_err(|e| e.to_string())?;
            if cli.json {
                println!("{}", json!({"session_id":new,"parent":id}));
            } else {
                println!("whim resume {new}");
            }
        }
        "profile" => {
            let log = load_events(&sessions_dir(cli).join(id).join("events.jsonl"))
                .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&workflows::profile(&log)).unwrap()
            );
        }
        _ => return Err("expected /fork or /profile without arguments".into()),
    }
    Ok(0)
}

fn isolated(cli: &Cli) -> Result<i32, String> {
    let (name, args) = cli
        .positional
        .split_first()
        .ok_or("provide a worktree name")?;
    let delegate = cli.command == "delegate";
    if delegate == args.is_empty() {
        return Err("use worktree NAME or delegate NAME TASK".into());
    }
    let dir = workflows::worktree(workspace(cli)?.root(), name)?;
    if !delegate {
        if cli.json {
            println!(
                "{}",
                json!({"workspace":dir,"branch":format!("whim/{name}")})
            );
        } else {
            println!("{}", dir.display());
        }
        return Ok(0);
    }
    eprintln!("isolated workspace {} on whim/{name}", dir.display());
    let mut child = cli.clone();
    child.workspace = Some(dir);
    child.overrides.no_mcp = true;
    cmd_run(&child, None, args)
}

fn cmd_undo(cli: &Cli) -> Result<i32, String> {
    let id = match cli.positional.first() {
        Some(id) if valid_session_id(id) => id.clone(),
        Some(id) => return Err(format!("invalid session id {id:?}")),
        None => latest_session(cli)?,
    };
    let s = load_settings(cli)?;
    let mut agent = build_agent(cli, &s, Some(&id), false)?;
    let r = agent.restore(cli.force, cli.file.as_deref(), cli.checkpoint)?;
    eprintln!("{}", undo_summary(&r));
    Ok(0)
}

struct SessionInfo {
    id: String,
    modified: std::time::SystemTime,
}

/// Saved sessions that can be resumed, oldest first by last activity.
fn list_sessions(dir: &Path) -> Vec<SessionInfo> {
    let mut out: Vec<SessionInfo> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .filter_map(|e| {
                let id = e.file_name().to_string_lossy().into_owned();
                if !valid_session_id(&id) {
                    return None;
                }
                let meta = std::fs::metadata(e.path().join("transcript.json")).ok()?;
                Some(SessionInfo {
                    id,
                    modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
                })
            })
            .collect(),
        Err(_) => vec![],
    };
    out.sort_by(|a, b| a.modified.cmp(&b.modified).then(a.id.cmp(&b.id)));
    out
}

fn latest_session(cli: &Cli) -> Result<String, String> {
    let dir = sessions_dir(cli);
    list_sessions(&dir)
        .pop()
        .map(|s| s.id)
        .ok_or_else(|| format!("no saved sessions in {}", dir.display()))
}

fn age(t: std::time::SystemTime) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(t)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86_400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

fn session_lines(dir: &Path) -> Vec<String> {
    let sessions = list_sessions(dir);
    if sessions.is_empty() {
        return vec![format!("no sessions in {}", dir.display())];
    }
    sessions
        .iter()
        .map(|info| {
            let events = load_events(&dir.join(&info.id).join("events.jsonl")).ok();
            let (status, tasks, last) = match &events {
                Some(e) => {
                    let tasks: Vec<&str> = e
                        .iter()
                        .filter(|x| x["type"] == "task")
                        .filter_map(|x| x["task"].as_str())
                        .collect();
                    (
                        summarize(e).final_status,
                        tasks.len(),
                        tasks.last().copied().unwrap_or(""),
                    )
                }
                None => ("unknown".into(), 0, ""),
            };
            format!(
                "{}  {:>8}  {:<13} {:>2} task(s)  {}",
                info.id,
                age(info.modified),
                status,
                tasks,
                text::clip(last.lines().next().unwrap_or(""), 60)
            )
        })
        .collect()
}

fn cmd_sessions(cli: &Cli) -> Result<i32, String> {
    let dir = sessions_dir(cli);
    let lines = session_lines(&dir);
    if list_sessions(&dir).is_empty() {
        eprintln!("{}", lines[0]);
        return Ok(0);
    }
    for line in lines {
        println!("{line}");
    }
    Ok(0)
}

fn cmd_inspect(cli: &Cli) -> Result<i32, String> {
    let target = cli
        .positional
        .first()
        .ok_or("inspect requires a session id or events.jsonl path")?;
    let direct = Path::new(target);
    let path = if direct.is_file() {
        direct.to_path_buf()
    } else if valid_session_id(target) {
        sessions_dir(cli).join(target).join("events.jsonl")
    } else {
        return Err(format!("invalid session id {target:?}"));
    };
    let events = load_events(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s = summarize(&events);
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&s).unwrap_or_default());
        return Ok(0);
    }
    println!("Session: {} ({})", s.session_id, s.final_status);
    println!("  events              : {}", s.event_count);
    println!("  turns / tool calls  : {} / {}", s.turns, s.tool_calls);
    println!(
        "  prompt / completion : {} / {} tok",
        s.prompt_tokens, s.completion_tokens
    );
    println!("  cache_n / prompt_n  : {} / {}", s.cache_n, s.prompt_n);
    println!("  guard interventions : {}", s.guard_interventions);
    println!("  compactions         : {}", s.compactions);
    if let Some(v) = &s.verification {
        println!("  verification        : {v}");
    }
    if !s.in_flight_tools.is_empty() {
        println!(
            "  UNKNOWN in-flight   : {} (started, no recorded result)",
            s.in_flight_tools.join(", ")
        );
    }
    Ok(0)
}

fn cmd_tools(cli: &Cli) -> Result<i32, String> {
    let reg = default_registry();
    let schemas = reg.active_schemas();
    let schema_chars = serde_json::to_string(&schemas).unwrap_or_default().len();
    let sys_tok = estimate_tokens(SYSTEM_PROMPT);
    let schema_tok = estimate_schema_tokens(&schemas);
    let workspace = cli.workspace.clone().unwrap_or_else(|| PathBuf::from("."));
    let s = load_settings(cli)?;
    let ins = load_instructions(&workspace, &s);
    let ins_section = ins.prompt_section();
    if cli.json {
        let v = json!({
            "system_prompt_chars": SYSTEM_PROMPT.len(),
            "system_prompt_est_tokens": sys_tok,
            "instruction_files": ins.files.iter().map(|f| json!({"path": f.display, "bytes": f.bytes, "truncated": f.truncated})).collect::<Vec<_>>(),
            "instructions_chars": ins_section.len(),
            "instructions_est_tokens": estimate_tokens(&ins_section),
            "core_schema_chars": schema_chars,
            "core_schema_est_tokens": schema_tok,
            "active_tools": reg.names(true),
            "optional_tools": reg.names(false),
            "schemas": schemas,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return Ok(0);
    }
    println!(
        "whim {} static prompt footprint (estimates at ~4 bytes/token)",
        env!("CARGO_PKG_VERSION")
    );
    println!(
        "  system prompt : {:5} chars (~{sys_tok} tok)",
        SYSTEM_PROMPT.len()
    );
    println!("  core schemas  : {schema_chars:5} chars (~{schema_tok} tok)");
    if !ins.is_empty() {
        println!(
            "  instructions  : {:5} chars (~{} tok) from {}",
            ins_section.len(),
            estimate_tokens(&ins_section),
            ins.summary()
        );
    }
    println!("  active tools  : {}", reg.names(true).join(", "));
    println!("  optional tools: {}", reg.names(false).join(", "));
    Ok(0)
}

fn cmd_mcp(cli: &Cli) -> Result<i32, String> {
    let s = load_settings(cli)?;
    if s.mcp_servers.is_empty() {
        let path = s
            .config_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "the user config file".into());
        println!("no MCP servers configured (add \"mcp_servers\" to {path}; see README)");
        return Ok(0);
    }
    let workspace = cli.workspace.clone().unwrap_or_else(|| PathBuf::from("."));
    let root = std::fs::canonicalize(&workspace)
        .map_err(|e| format!("workspace {}: {e}", workspace.display()))?;
    let reports = mcp::start_all(&s.mcp_servers, &root);
    let mut failed = 0;
    let mut out = Vec::new();
    for (r, cfg) in reports.iter().zip(&s.mcp_servers) {
        let ms = r.elapsed.as_millis() as u64;
        let perm = if s.mcp_forced {
            s.mcp
        } else {
            cfg.permission.unwrap_or(s.mcp)
        };
        match &r.result {
            Ok(c) => out.push(json!({
                "server": r.name, "ok": true, "target": cfg.describe(), "permission": perm.to_string(),
                "protocol": c.protocol, "server_name": c.server_name, "server_version": c.server_version,
                "ms": ms, "eager": cfg.eager, "defer": cfg.defer,
                "tools": c.tools.iter().map(|t| json!({"name": t.local_name, "remote_name": t.remote_name, "description": t.description})).collect::<Vec<_>>(),
                "skipped": c.skipped.iter().map(|(n, w)| json!({"name": n, "reason": w})).collect::<Vec<_>>(),
                "instructions": c.instructions,
            })),
            Err(e) => {
                failed += 1;
                out.push(json!({"server": r.name, "ok": false, "target": cfg.describe(), "error": e, "ms": ms}));
            }
        }
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        for v in &out {
            let name = v["server"].as_str().unwrap_or("");
            if v["ok"] == true {
                println!(
                    "{name}: ok · {} {} · protocol {} · {} ms · permission {}{}",
                    v["server_name"].as_str().unwrap_or(""),
                    v["server_version"].as_str().unwrap_or(""),
                    v["protocol"].as_str().unwrap_or(""),
                    v["ms"],
                    v["permission"].as_str().unwrap_or(""),
                    if v["eager"] == true {
                        " · eager"
                    } else if v["defer"] == true {
                        " · deferred"
                    } else {
                        ""
                    }
                );
                for t in v["tools"].as_array().into_iter().flatten() {
                    println!(
                        "  {}  {}",
                        t["name"].as_str().unwrap_or(""),
                        text::clip(t["description"].as_str().unwrap_or(""), 90)
                    );
                }
                for t in v["skipped"].as_array().into_iter().flatten() {
                    println!(
                        "  (skipped {}: {})",
                        t["name"].as_str().unwrap_or(""),
                        t["reason"].as_str().unwrap_or("")
                    );
                }
            } else {
                println!(
                    "{name}: FAILED after {} ms · {}\n  {}",
                    v["ms"],
                    v["target"].as_str().unwrap_or(""),
                    v["error"].as_str().unwrap_or("")
                );
            }
        }
    }
    Ok(if failed > 0 { 1 } else { 0 })
}

fn chatgpt_session(s: &Settings) -> Result<chatgpt::Session, String> {
    let config = s
        .config_path
        .as_ref()
        .ok_or("cannot find your config directory; set WHIM_CONFIG")?;
    Ok(chatgpt::Session::new(
        Default::default(),
        chatgpt::auth_path(config),
    ))
}

/// `login`, `logout` and `models`: the ChatGPT account, whatever the provider.
fn cmd_account(cli: &Cli) -> Result<i32, String> {
    if cli.positional.iter().any(|p| p != "chatgpt") {
        return Err("only ChatGPT sign-in is supported".into());
    }
    let config = config::default_config_path()
        .ok_or("cannot find your config directory; set WHIM_CONFIG")?;
    let path = chatgpt::auth_path(&config);
    let endpoints = chatgpt::Endpoints::default();
    let session = chatgpt::Session::new(endpoints.clone(), path.clone());
    let list = || -> Result<(), String> {
        for (slug, name) in session.models()? {
            println!("  {slug:<24} {name}");
        }
        Ok(())
    };
    match cli.command.as_str() {
        "login" => {
            let account = chatgpt::login(
                &endpoints,
                &path,
                &mut |url| {
                    println!(
                        "Continue with ChatGPT in your browser. If it did not open, visit:\n\n{url}\n"
                    );
                    chatgpt::open_browser(url);
                },
                std::time::Duration::from_secs(600),
            )?;
            println!(
                "Signed in as {}. You're using your ChatGPT plan.",
                account.email
            );
            println!("Manage usage: https://chatgpt.com/settings/usage\n\nModels:");
            list()?;
            println!("\nRun: whim --provider chatgpt -m <model>");
        }
        "logout" => {
            if chatgpt::logout(&endpoints, &path, cli.forget)? {
                println!("Signed out.");
            } else {
                println!(
                    "Signed out here, but OpenAI did not confirm it. Remove Whim in ChatGPT under Settings > Security and login > Sign in with ChatGPT."
                );
            }
        }
        _ => list()?,
    }
    Ok(0)
}

fn cmd_config(cli: &Cli) -> Result<i32, String> {
    let s = load_settings(cli)?;
    let path = s
        .config_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(none)".into());
    println!("config file   : {path}");
    println!("provider      : {}", s.provider);
    println!("base_url      : {}", s.base_url);
    if !s.model_explicit && s.preset_key_env.is_some() {
        println!(
            "model         : {} (unset; pass -m <model>, set WHIM_MODEL, or set \"model\" in config)",
            s.model
        );
    } else {
        println!("model         : {}", s.model);
    }
    if s.provider == "chatgpt" {
        let account = chatgpt_session(&s)?.account();
        println!(
            "chatgpt       : {}",
            account.map_or("not signed in (run `whim login`)".into(), |a| format!(
                "signed in as {}",
                a.email
            ))
        );
    }
    println!(
        "api key       : {}",
        match (&s.api_key, &s.api_key_env, s.preset_key_env) {
            (Some(_), Some(env), _) => format!("set (from ${env})"),
            (_, _, Some(expected)) =>
                format!("none (set {expected}, WHIM_API_KEY, or --api-key-env VAR)"),
            _ => "none".into(),
        }
    );
    println!("exec / write  : {} / {}", s.exec, s.write);
    println!(
        "mcp           : {} ({} server(s){})",
        s.mcp,
        s.mcp_servers.len(),
        if s.mcp_servers.is_empty() {
            String::new()
        } else {
            format!(
                ": {}",
                s.mcp_servers
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    );
    println!("stream        : {}", s.stream);
    println!("max_turns     : {}", s.max_turns);
    println!("retries       : {}", s.retries);
    if let Some(e) = &s.effort {
        println!("effort        : {e}");
    }
    println!("context_budget: {}", s.context_budget);
    if !s.test_commands.is_empty() {
        println!("test_commands : {}", s.test_commands.join(" | "));
    }
    if !s.allow_commands.is_empty() {
        println!("allow_commands: {}", s.allow_commands.join(" | "));
    }
    if !s.deny_commands.is_empty() {
        println!("deny_commands : {}", s.deny_commands.join(" | "));
    }
    println!(
        "instructions  : {}",
        if s.instructions { "on" } else { "off" }
    );
    println!(
        "reasoning_answer: {}",
        if s.reasoning_answer { "on" } else { "off" }
    );
    println!(
        "answer_format_retry: {}",
        if s.answer_format_retry { "on" } else { "off" }
    );
    println!(
        "verify_nudge  : {}",
        if s.verify_nudge { "on" } else { "off" }
    );
    println!(
        "syntax_check  : {}",
        if s.syntax_check { "on" } else { "off" }
    );
    println!(
        "presets       : {}",
        PRESETS
            .iter()
            .map(|p| format!("{}={}", p.name, p.base_url))
            .collect::<Vec<_>>()
            .join("  ")
    );
    Ok(0)
}

pub fn main_with(args: &[String]) -> i32 {
    let cli = match parse_args(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}\n\nRun `whim --help` for usage.");
            return 1;
        }
    };
    if cli.version {
        println!("whim {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }
    if cli.help {
        print!("{USAGE}");
        return 0;
    }
    let result = match cli.command.as_str() {
        "run" | "plan" => cmd_run(&cli, None, &cli.positional),
        "nav" => navigate(&cli),
        "map" | "tests" => show_catalog(&cli, &cli.positional, cli.command == "tests"),
        "worktree" | "delegate" => isolated(&cli),
        "fork" | "profile" => match cli.positional.as_slice() {
            [] => latest_session(&cli).and_then(|id| saved_action(&cli, &cli.command, &id)),
            [id] => saved_action(&cli, &cli.command, id),
            _ => Err("expected at most one session id".into()),
        },
        "chat" => cmd_chat(&cli, None),
        "resume" => match cli.positional.split_first() {
            Some((id, task)) if valid_session_id(id) => {
                if task.is_empty() {
                    cmd_chat(&cli, Some(id))
                } else {
                    cmd_run(&cli, Some(id), task)
                }
            }
            Some((id, _)) => Err(format!("invalid session id {id:?}")),
            None => latest_session(&cli).and_then(|id| {
                eprintln!("resuming most recent session {id}");
                cmd_chat(&cli, Some(&id))
            }),
        },
        "continue" => latest_session(&cli).and_then(|id| {
            if cli.positional.is_empty() {
                cmd_chat(&cli, Some(&id))
            } else {
                cmd_run(&cli, Some(&id), &cli.positional)
            }
        }),
        "undo" => cmd_undo(&cli),
        "sessions" => cmd_sessions(&cli),
        "inspect" => cmd_inspect(&cli),
        "tools" => cmd_tools(&cli),
        "config" => cmd_config(&cli),
        "login" | "logout" | "models" => cmd_account(&cli),
        "mcp" => cmd_mcp(&cli),
        "" if io::stdin().is_terminal() => cmd_chat(&cli, None),
        _ => {
            print!("{USAGE}");
            Ok(0)
        }
    };
    // MCP servers closed with their session exit in parallel; wait for them.
    mcp::stdio::finish_shutdowns();
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn proposed_changes_are_shown_before_they_happen() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\r\ntwo\r\n").unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        let style = Style { color: false };
        let show = |tool: &str, args: Value| {
            proposed_diff(&ws, tool, &args).map(|d| render_diff(&style, &d, 10))
        };
        let edit = show(
            "edit",
            json!({"path": "a.txt", "old": "two", "new": "2\u{1b}[2J"}),
        );
        assert_eq!(
            edit.unwrap(),
            "    1   one\n    2 - two\n    2 + 2\\u{1b}[2J\n"
        );
        // The preview shows the same indentation repair that `edit` makes.
        std::fs::write(dir.path().join("b.py"), "def f():\n    a()\n    b()\n").unwrap();
        let edit = show(
            "edit",
            json!({"path": "b.py", "old": "a()\nb()", "new": "c()\nb()"}),
        );
        assert!(edit.unwrap().contains("+     c()"));
        let args = json!({"path": "b.py", "old": "a()", "new": "c()", "more": [{"old": "b()", "new": "d()"}]});
        assert_eq!(tool_summary("edit", &args), "edit b.py (2 places)");
        let edit = show("edit", args).unwrap();
        assert!(
            edit.contains("+     c()") && edit.contains("+     d()"),
            "{edit}"
        );
        let write = show("write", json!({"path": "new.txt", "content": "x\n"}));
        assert_eq!(write.unwrap(), "    1 + x\n");
        assert_eq!(
            show("edit", json!({"path": "a.txt", "old": "zz", "new": ""})),
            None
        );
        assert_eq!(show("write", json!({"path": "../a", "content": ""})), None);
        // Refused by `edit` for its size, so it may not be built for a preview.
        std::fs::write(dir.path().join("many.txt"), "a".repeat(500_000)).unwrap();
        let args = json!({"path": "many.txt", "old": "a", "new": "b".repeat(60_000), "all": true});
        assert_eq!(show("edit", args), None);
        std::fs::write(dir.path().join("bin"), b"\0\0\x01").unwrap();
        assert_eq!(show("write", json!({"path": "bin", "content": "x"})), None);
    }

    #[test]
    fn approval_replies() {
        let rules = || Some(vec![vec!["cargo".to_string(), "test".to_string()]]);
        assert_eq!(parse_approval("Y\n", rules()), Approval::Once);
        assert_eq!(parse_approval("a", None), Approval::Always);
        assert_eq!(
            parse_approval("p", rules()),
            Approval::AlwaysRules(rules().unwrap())
        );
        for no in ["", "\n", "n", "No"] {
            assert_eq!(parse_approval(no, rules()), Approval::Deny);
        }
        // `p` when it wasn't offered must not approve anything.
        assert_eq!(parse_approval("p", None), Approval::Deny);
        assert_eq!(
            parse_approval("no, use make test\n", None),
            Approval::DenyWith("use make test".into())
        );
    }

    #[test]
    fn parses_run_with_options() {
        let c = parse_args(&args(&[
            "run",
            "-w",
            "/tmp/x",
            "--exec=allow",
            "--max-turns",
            "5",
            "--test-cmd",
            "just test",
            "--test-cmd=make ci",
            "fix",
            "the",
            "bug",
        ]))
        .unwrap();
        assert_eq!(c.command, "run");
        assert_eq!(c.positional, ["fix", "the", "bug"]);
        assert_eq!(c.workspace, Some(PathBuf::from("/tmp/x")));
        assert_eq!(c.overrides.exec, Some(Mode::Allow));
        assert_eq!(c.overrides.max_turns, Some(5));
        assert_eq!(c.overrides.test_commands, ["just test", "make ci"]);
    }

    #[test]
    fn rejects_unknown_and_api_key_flag() {
        assert!(parse_args(&args(&["run", "--bogus", "x"])).is_err());
        assert!(parse_args(&args(&["run", "--reasoning-answer", "maybe", "x"])).is_err());
        let c = parse_args(&args(&["run", "--reasoning-answer", "off", "x"])).unwrap();
        assert_eq!(c.overrides.reasoning_answer, Some(false));
        let c = parse_args(&args(&["run", "--reasoning-answer=on", "x"])).unwrap();
        assert_eq!(c.overrides.reasoning_answer, Some(true));
        assert!(parse_args(&args(&["run", "--answer-format-retry", "maybe", "x"])).is_err());
        let c = parse_args(&args(&["run", "--answer-format-retry", "off", "x"])).unwrap();
        assert_eq!(c.overrides.answer_format_retry, Some(false));
        assert!(parse_args(&args(&["run", "--api-key", "sk-123", "x"])).is_err());
        assert!(parse_args(&args(&["--exec", "maybe"])).is_err());
        assert!(parse_args(&args(&["frobnicate"])).is_err());
    }

    #[test]
    fn double_dash_passes_task_verbatim() {
        let c = parse_args(&args(&["run", "--", "--explain", "-w"])).unwrap();
        assert_eq!(c.positional, ["--explain", "-w"]);
    }

    #[test]
    fn progress_line_never_contains_reasoning_text() {
        let t = |r, b| {
            progress_text(
                Progress {
                    reasoning_bytes: r,
                    tool_bytes: b,
                },
                Duration::from_secs(7),
            )
        };
        assert_eq!(t(0, 0), "  waiting for model… 7s");
        assert_eq!(t(1200, 0), "  thinking… ~300 tokens, 7s");
        assert_eq!(t(1200, 40), "  writing tool call… ~10 tokens, 7s");
    }

    #[test]
    fn summaries_are_single_line() {
        assert_eq!(
            tool_summary("exec", &json!({"cmd": "cargo test\n--all"})),
            "$ cargo test --all"
        );
        assert_eq!(
            tool_summary("read", &json!({"path": "a.rs", "start": 3, "end": 9})),
            "read a.rs L3-9"
        );
    }
}
