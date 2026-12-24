//! What a front end needs to run the agent: build one from settings, then drive
//! it from another thread with streamed events, approvals, cancel and undo.
//!
//! The terminal client and the desktop app both build their agent with
//! [`assemble`], so they share the permission rules and everything else.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::UNIX_EPOCH;

use serde::Serialize;
use serde_json::{Value, json};

use crate::agent::{Agent, AgentConfig, SYSTEM_PROMPT, UiEvent};
use crate::cli;
use crate::command_rules::CommandRules;
use crate::config::Settings;
use crate::context::ContextBudget;
use crate::detect;
use crate::diff::{Diff, LineKind};
use crate::events::load_events;
use crate::image::{Image, MAX_IMAGES};
use crate::instructions::{self, Instructions};
use crate::mcp;
use crate::message::Role;
use crate::permissions::{Approval, Approver, Capability, Mode, PermissionPolicy};
use crate::provider::{Api, OpenAiConfig, OpenAiProvider, TokenSource};
use crate::redact::Redactor;
use crate::text;
use crate::workspace::Workspace;

/// An agent for `workspace` with the provider, permissions and instruction
/// files from `s`. It has no approver or observer yet: the caller adds those.
pub fn assemble(
    workspace: &Path,
    s: &Settings,
    resume: Option<&str>,
    persist: bool,
) -> Result<(Agent, Instructions), String> {
    let mut s = s.clone();
    detect::apply_limits(&mut s, &|_| {});
    let s = &s;
    let chatgpt = (s.provider == "chatgpt")
        .then(|| cli::chatgpt_session(s))
        .transpose()?;
    if chatgpt.as_ref().is_some_and(|c| c.account().is_none()) {
        return Err("not signed in to ChatGPT; run `whim login`".into());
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
    let instructions = load_instructions(workspace, s);
    let config = AgentConfig {
        system_prompt: instructions.apply(SYSTEM_PROMPT),
        max_turns: s.max_turns,
        budget: ContextBudget {
            max_tokens: s.context_budget,
            ..Default::default()
        },
        persist,
        test_commands: s.test_commands.clone(),
        reasoning_answer: s.reasoning_answer,
        answer_format_retry: s.answer_format_retry,
        verify_nudge: s.verify_nudge,
        syntax_check: s.syntax_check,
        ..Default::default()
    };
    let redactor = cli::redactor(s);
    let agent = match resume {
        Some(id) => Agent::resume(workspace, Box::new(provider), config, perms, redactor, id),
        None => Agent::new(workspace, Box::new(provider), config, perms, redactor),
    }
    .map_err(|e| format!("cannot start session in {}: {e}", workspace.display()))?;
    Ok((agent, instructions))
}

/// Instruction files for `workspace`, or none when disabled or the workspace is missing.
pub(crate) fn load_instructions(workspace: &Path, s: &Settings) -> Instructions {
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

/// How starting one configured MCP server went.
pub struct McpStart {
    pub name: String,
    /// The protocol, the number of tools added and a line per skipped tool.
    pub result: Result<(String, usize, Vec<String>), String>,
    pub ms: u64,
}

/// Start the configured MCP servers and register their tools. A server that
/// fails to start is reported; the session still runs.
pub fn connect_mcp(agent: &mut Agent, s: &Settings) -> Vec<McpStart> {
    let mut immediate = Vec::new();
    for cfg in &s.mcp_servers {
        let effective = if s.mcp_forced {
            s.mcp
        } else {
            cfg.permission.unwrap_or(s.mcp)
        };
        if !cfg.defer {
            immediate.push(cfg.clone());
        } else if effective != Mode::Deny {
            agent.defer_mcp(cfg.clone());
        }
    }
    let mut out = Vec::new();
    for report in mcp::start_cancellable(immediate, agent.workspace().root(), None) {
        let ms = report.elapsed.as_millis() as u64;
        let result = match report.result {
            Ok(c) => {
                let rejected = agent.add_external_tools(c.specs());
                let count = c.tools.len() - rejected.len();
                agent.log_event(
                    "mcp_server",
                    json!({"server": report.name, "ok": true, "protocol": c.protocol, "tools": count, "ms": ms,
                           "skipped": c.skipped.len() + rejected.len()}),
                );
                let mut skipped: Vec<String> = c
                    .skipped
                    .iter()
                    .map(|(name, why)| format!("{name}: {why}"))
                    .collect();
                skipped.extend(rejected.iter().map(|n| format!("{n}: name already in use")));
                let protocol = c.protocol.to_string();
                // Keep the server alive for the session: tools hold it.
                drop(c.server);
                Ok((protocol, count, skipped))
            }
            Err(e) => {
                agent.log_event(
                    "mcp_server",
                    json!({"server": report.name, "ok": false, "error": e, "ms": ms}),
                );
                Err(e.to_string())
            }
        };
        out.push(McpStart {
            name: report.name,
            result,
            ms,
        });
    }
    out
}

/// One line of a diff: `kind` is `"+"`, `"-"`, `" "` or `"@"` (a new hunk).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Line {
    pub kind: &'static str,
    pub number: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileDiff {
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<Line>,
}

/// Longer diffs are cut here so one huge write cannot stall the window.
const MAX_DIFF_LINES: usize = 2_000;

fn file_diff(d: &Diff) -> FileDiff {
    FileDiff {
        added: d.added,
        removed: d.removed,
        lines: d
            .lines
            .iter()
            .take(MAX_DIFF_LINES)
            .map(|l| Line {
                kind: match l.kind {
                    LineKind::Added => "+",
                    LineKind::Removed => "-",
                    LineKind::Context => " ",
                    LineKind::Hunk => "@",
                },
                number: l.number,
                text: l.text.clone(),
            })
            .collect(),
    }
}

/// Everything a front end is told, as JSON with a `type` field.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// A task was accepted and the agent is working on it.
    Started {
        task: String,
        /// Names of the images sent with it.
        images: Vec<String>,
    },
    /// Streamed answer text.
    Text {
        delta: String,
    },
    /// The model is generating. Byte counts only, never reasoning text.
    Generating,
    ToolStart {
        name: String,
        summary: String,
    },
    ToolEnd {
        name: String,
        ok: bool,
        summary: String,
    },
    FileChanged {
        path: String,
        created: bool,
        diff: Option<FileDiff>,
    },
    /// The agent is blocked until [`Host::answer`] is called with `id`.
    Approval {
        id: u64,
        capability: String,
        tool: String,
        /// The command, the path, or the tool arguments.
        detail: String,
        /// The change `edit` or `write` would make, when it can be previewed.
        diff: Option<FileDiff>,
        /// Command prefixes that "always allow" would add, e.g. `cargo test`.
        prefixes: Vec<String>,
    },
    Notice {
        text: String,
    },
    Done {
        status: String,
        stop_reason: String,
        final_answer: String,
        verification: crate::verify::Verification,
        context_percent: u8,
    },
    /// The conversation is being summarized; [`Event::Compacted`] follows.
    Compacting,
    Compacted {
        tokens_before: usize,
        tokens_after: usize,
        context_percent: u8,
        /// Why there is no summary, when old steps were shortened instead.
        note: Option<String>,
    },
    Undone {
        restored: Vec<String>,
        removed: Vec<String>,
        /// Commands that ran in that task; what they changed is not restored.
        commands: u32,
        warnings: Vec<String>,
    },
    Error {
        message: String,
    },
}

/// The person's answer to an approval.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Once,
    /// Stop asking about this: the offered command prefixes, or else this exact
    /// request.
    Always,
    /// Refuse, optionally saying what to do instead.
    Deny(Option<String>),
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

struct Pending {
    id: u64,
    reply: mpsc::Sender<Reply>,
}

enum Command {
    Run(String, Vec<Image>),
    Compact(Option<String>),
    Effort(Option<String>),
    Check(Option<String>),
    Undo,
}

/// A deny rule wins even over the person's own check command.
pub(crate) fn check_allowed(rules: &CommandRules, command: &str) -> Result<(), String> {
    match rules.denied(command) {
        Some(rule) => Err(format!("the check matches the denied command `{rule}`")),
        None => Ok(()),
    }
}

/// What the front end was shown, kept next to the session so that reopening it
/// brings back diffs and check results, which the transcript does not hold.
const VIEW_LOG: &str = "view.jsonl";
const MAX_VIEW_BYTES: u64 = 32 * 1024 * 1024;

struct ViewLog {
    path: PathBuf,
    redactor: Redactor,
    /// Streamed text not written yet, so a reply is one line and not hundreds.
    text: String,
}

impl ViewLog {
    fn record(&mut self, event: &Event) {
        match event {
            Event::Text { delta } => self.text.push_str(delta),
            // Only matters while it is happening.
            Event::Generating | Event::Approval { .. } | Event::Compacting => {}
            _ => {
                if !self.text.is_empty() {
                    let delta = std::mem::take(&mut self.text);
                    self.write(&Event::Text { delta });
                }
                self.write(event);
            }
        }
    }

    /// A failure only costs the replay, so it is not reported.
    fn write(&self, event: &Event) {
        // Never follow a link that a repository may have shipped.
        if std::fs::symlink_metadata(&self.path).is_ok_and(|m| !m.is_file()) {
            return;
        }
        let Ok(value) = serde_json::to_value(event) else {
            return;
        };
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        if let Ok(mut file) = options.open(&self.path) {
            let _ = file.write_all(format!("{}\n", self.redactor.value(&value)).as_bytes());
        }
    }
}

/// The events of a saved session as they were shown, or `None` when the record
/// is missing or the session has since been used without it (from the terminal,
/// say). [`history`] is the fallback.
pub fn replay(workspace: &Path, session_id: &str) -> Option<Vec<Value>> {
    if session_id.is_empty()
        || !session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let dir = workspace.join(".whim").join("sessions").join(session_id);
    let path = dir.join(VIEW_LOG);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_VIEW_BYTES {
        return None;
    }
    let shown = load_events(&path).ok()?;
    let logged = load_events(&dir.join("events.jsonl")).ok()?;
    let count = |events: &[Value], kind: &str| events.iter().filter(|e| e["type"] == kind).count();
    (count(&shown, "started") == count(&logged, "task")
        && count(&shown, "undone") == count(&logged, "undo"))
    .then_some(shown)
}

/// Recover the data from a poisoned lock: every value here stays valid.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// An agent running on its own thread, one task at a time.
pub struct Host {
    commands: mpsc::Sender<Command>,
    pending: Arc<Mutex<Option<Pending>>>,
    cancel: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    rules: Arc<Mutex<CommandRules>>,
    session_id: String,
}

fn approver(
    workspace: Option<Workspace>,
    rules: Arc<Mutex<CommandRules>>,
    pending: Arc<Mutex<Option<Pending>>>,
    cancel: Arc<AtomicBool>,
    sink: Sink,
) -> Approver {
    let next = AtomicU64::new(1);
    Box::new(move |capability, tool, args| {
        let text_of = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
        let detail = match capability {
            Capability::Exec => text_of("cmd").to_string(),
            Capability::Write => text_of("path").to_string(),
            Capability::Mcp => {
                text::clip(&serde_json::to_string(args).unwrap_or_default(), 400).to_string()
            }
        };
        let offer = (capability == Capability::Exec)
            .then(|| lock(&rules).suggestions(text_of("cmd")))
            .flatten();
        let diff = workspace
            .as_ref()
            .filter(|_| capability == Capability::Write)
            .and_then(|ws| cli::proposed_diff(ws, tool, args));
        let id = next.fetch_add(1, Ordering::SeqCst);
        let (reply, answer) = mpsc::channel();
        {
            // Under the lock, so `cancel` either sees this request or ran before it.
            let mut slot = lock(&pending);
            if cancel.load(Ordering::SeqCst) {
                return Approval::Deny;
            }
            *slot = Some(Pending { id, reply });
        }
        sink(Event::Approval {
            id,
            capability: capability.to_string(),
            tool: tool.to_string(),
            detail: text::printable(&detail).into_owned(),
            diff: diff.as_ref().map(file_diff),
            prefixes: offer
                .iter()
                .flatten()
                .map(|words| words.join(" "))
                .collect(),
        });
        match answer.recv() {
            Ok(Reply::Once) => Approval::Once,
            Ok(Reply::Always) => match offer {
                Some(prefixes) => Approval::AlwaysRules(prefixes),
                None => Approval::Always,
            },
            Ok(Reply::Deny(Some(why))) if !why.trim().is_empty() => Approval::DenyWith(why),
            _ => Approval::Deny,
        }
    })
}

impl Host {
    /// Take over `agent` and report everything it does to `sink`.
    pub fn start(mut agent: Agent, sink: Sink) -> Host {
        let (commands, inbox) = mpsc::channel::<Command>();
        let pending: Arc<Mutex<Option<Pending>>> = Arc::default();
        let cancel = agent.cancel_handle();
        let busy = Arc::new(AtomicBool::new(false));
        let session_id = agent.session_id().to_string();
        let rules = agent.permissions.shared_rules();
        let log = agent.session_dir().map(|dir| {
            Mutex::new(ViewLog {
                path: dir.join(VIEW_LOG),
                redactor: agent.redactor(),
                text: String::new(),
            })
        });
        let sink: Sink = Arc::new(move |event: Event| {
            if let Some(log) = &log {
                lock(log).record(&event);
            }
            sink(event);
        });

        agent.permissions.approver = Some(approver(
            Workspace::new(agent.workspace().root()).ok(),
            rules.clone(),
            pending.clone(),
            cancel.clone(),
            sink.clone(),
        ));
        let events = sink.clone();
        agent.set_observer(Box::new(move |ev| {
            events(match ev {
                UiEvent::Text(t) => Event::Text { delta: t.into() },
                UiEvent::Generating(_) => Event::Generating,
                UiEvent::GenerationDone => return,
                UiEvent::ToolStart { name, args } => Event::ToolStart {
                    name: name.into(),
                    summary: cli::tool_summary(name, args),
                },
                UiEvent::ToolEnd { name, output } => Event::ToolEnd {
                    name: name.into(),
                    ok: output.ok,
                    summary: cli::result_summary(output),
                },
                UiEvent::FileChanged {
                    path,
                    created,
                    diff,
                } => Event::FileChanged {
                    path: path.into(),
                    created,
                    diff: diff.map(file_diff),
                },
                UiEvent::Notice(n) => Event::Notice { text: n.into() },
            })
        }));

        let working = busy.clone();
        let percent = |agent: &Agent| {
            let usage = agent.context_usage();
            (usage.estimated_tokens * 100 / usage.budget_tokens.max(1)).min(100) as u8
        };
        std::thread::spawn(move || {
            // Ends when the `Host` is dropped, which also drops the agent and
            // stops its background commands.
            for command in inbox {
                match command {
                    Command::Run(task, images) => {
                        let names = images.iter().map(|i| i.name.clone()).collect();
                        if let Err(message) = images
                            .into_iter()
                            .try_for_each(|image| agent.attach_image(image))
                        {
                            working.store(false, Ordering::SeqCst);
                            sink(Event::Error { message });
                            continue;
                        }
                        sink(Event::Started {
                            task: task.clone(),
                            images: names,
                        });
                        let r = agent.run(&task);
                        let context_percent = percent(&agent);
                        working.store(false, Ordering::SeqCst);
                        sink(Event::Done {
                            status: r.status.as_str().into(),
                            stop_reason: r.stop_reason,
                            final_answer: r.final_answer,
                            verification: r.verification,
                            context_percent,
                        });
                    }
                    Command::Effort(effort) => {
                        agent.set_effort(effort.as_deref());
                    }
                    Command::Check(check) => agent.config.until = check,
                    Command::Compact(focus) => {
                        sink(Event::Compacting);
                        // Without a summary, shorten old steps, which needs no model.
                        let done = match agent.summarize_history(focus.as_deref()) {
                            Ok(report) => Ok((report, None)),
                            Err(e) if e.ends_with("interrupted") => Err(e),
                            Err(e) => {
                                let report = agent.compact_now();
                                if report.changed() {
                                    Ok((report, Some(e)))
                                } else {
                                    Err(e)
                                }
                            }
                        };
                        let context_percent = percent(&agent);
                        working.store(false, Ordering::SeqCst);
                        sink(match done {
                            Ok((report, note)) => Event::Compacted {
                                tokens_before: report.tokens_before,
                                tokens_after: report.tokens_after,
                                context_percent,
                                note,
                            },
                            Err(message) => Event::Error { message },
                        });
                    }
                    Command::Undo => {
                        let done = agent.undo(false);
                        working.store(false, Ordering::SeqCst);
                        sink(match done {
                            Ok(r) => Event::Undone {
                                restored: r.restored,
                                removed: r.removed,
                                commands: r.commands,
                                warnings: r.warnings,
                            },
                            Err(message) => Event::Error { message },
                        });
                    }
                }
            }
        });

        Host {
            commands,
            pending,
            cancel,
            busy,
            rules,
            session_id,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    fn send(&self, command: Command) -> Result<(), String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err("a task is already running".into());
        }
        self.queue(command)
    }

    pub fn run(&self, task: &str) -> Result<(), String> {
        self.run_with(task, Vec::new())
    }

    /// Run `task` with images attached to it.
    pub fn run_with(&self, task: &str, images: Vec<Image>) -> Result<(), String> {
        if task.trim().is_empty() {
            return Err("the task is empty".into());
        }
        if images.len() > MAX_IMAGES {
            return Err(format!("at most {MAX_IMAGES} images can be sent at once"));
        }
        self.send(Command::Run(task.to_string(), images))
    }

    /// Replace the conversation with a model-written summary.
    pub fn compact(&self, focus: Option<&str>) -> Result<(), String> {
        let focus = focus.map(str::trim).filter(|f| !f.is_empty());
        self.send(Command::Compact(focus.map(str::to_string)))
    }

    /// Reasoning effort from the next task on; `None` leaves it to the model.
    pub fn set_effort(&self, effort: Option<&str>) -> Result<(), String> {
        let effort = effort.map(crate::compat::parse_effort).transpose()?;
        self.queue(Command::Effort(effort))
    }

    /// A command to run after each task from now on, until it passes. Like
    /// `--until` in the terminal, it is the person's own command and needs no
    /// approval.
    pub fn set_check(&self, command: Option<&str>) -> Result<(), String> {
        let command = command.map(str::trim).filter(|c| !c.is_empty());
        if let Some(command) = command {
            check_allowed(&lock(&self.rules), command)?;
        }
        self.queue(Command::Check(command.map(str::to_string)))
    }

    fn queue(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "the agent thread has stopped".into())
    }

    /// Revert the file changes of the last task that made any.
    pub fn undo(&self) -> Result<(), String> {
        self.send(Command::Undo)
    }

    /// Answer the approval `id`. An answer to an older request is refused, so a
    /// late click can never approve something else.
    pub fn answer(&self, id: u64, reply: Reply) -> Result<(), String> {
        let mut slot = lock(&self.pending);
        match slot.take() {
            Some(p) if p.id == id => p
                .reply
                .send(reply)
                .map_err(|_| "the agent is no longer waiting".into()),
            other => {
                *slot = other;
                Err("that approval is no longer pending".into())
            }
        }
    }

    /// Interrupt the running task, refusing any approval it is waiting on.
    pub fn cancel(&self) {
        let slot = {
            let mut slot = lock(&self.pending);
            if self.is_busy() {
                self.cancel.store(true, Ordering::SeqCst);
            }
            slot.take()
        };
        if let Some(p) = slot {
            let _ = p.reply.send(Reply::Deny(None));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A saved session, for a list in a front end.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SessionEntry {
    pub id: String,
    /// The first line of its first task.
    pub title: String,
    /// Seconds since 1970.
    pub modified: u64,
}

/// Saved sessions of `workspace`, most recent first.
pub fn sessions(workspace: &Path) -> Vec<SessionEntry> {
    let dir: PathBuf = workspace.join(".whim").join("sessions");
    cli::list_sessions(&dir)
        .into_iter()
        .rev()
        .map(|info| {
            let title = load_events(&dir.join(&info.id).join("events.jsonl"))
                .ok()
                .and_then(|events| {
                    events
                        .iter()
                        .find(|e| e["type"] == "task")
                        .and_then(|e| e["task"].as_str())
                        .and_then(|t| t.lines().next())
                        .map(|t| text::clip(&text::printable(t), 80).to_string())
                })
                .unwrap_or_else(|| "Untitled".into());
            SessionEntry {
                title,
                modified: info
                    .modified
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs()),
                id: info.id,
            }
        })
        .collect()
}

/// One line of a reopened conversation.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Past {
    Said { text: String, images: Vec<String> },
    Text { text: String },
    Tool { summary: String },
}

/// What was said and done so far, for showing a reopened session.
pub fn history(agent: &Agent) -> Vec<Past> {
    let mut out = Vec::new();
    for m in agent.messages() {
        let content = m.content.as_deref().unwrap_or("");
        match m.role {
            Role::User => {
                // Whim's own notes to the model are not something the person said.
                let said = content
                    .split("\n\n")
                    .filter(|p| !p.starts_with("[whim]"))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !said.is_empty() {
                    let images = m.images.iter().map(|i| i.name.clone()).collect();
                    out.push(Past::Said { text: said, images });
                }
            }
            Role::Assistant => {
                if !content.is_empty() {
                    out.push(Past::Text {
                        text: content.to_string(),
                    });
                }
                for call in &m.tool_calls {
                    let args =
                        serde_json::from_str(&call.function.arguments).unwrap_or(Value::Null);
                    out.push(Past::Tool {
                        summary: cli::tool_summary(&call.function.name, &args),
                    });
                }
            }
            _ => {}
        }
    }
    out
}
