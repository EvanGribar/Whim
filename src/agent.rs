//! The agent coordinator: compact prompt, permission-checked tools, loop guard,
//! observation spilling, event log, interruption and session recovery.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::answer_format;
use crate::checkpoint::{Checkpoint, Checkpoints, UndoReport};
use crate::compat;
use crate::context::{
    Calibration, CompactionReport, ContextBudget, ObservationStore, estimate_messages_tokens,
    estimate_schema_tokens, is_context_overflow,
};
use crate::diff::{Diff, diff};
use crate::events::{EventLog, new_session_id};
use crate::fileio;
use crate::image::{Image, MAX_IMAGES};
use crate::jobs::JobStore;
use crate::loop_guard::{self, Action, LoopGuard};
use crate::mcp::{self, DeferredServer, config::McpServerConfig};
use crate::message::{Message, Reasoning, Role, ToolCall};
use crate::permissions::{Mode, PermissionPolicy};
use crate::provider::{
    FINISH_REPETITION, ModelResponse, Progress, Provider, ProviderError, StreamEvent,
};
use crate::redact::Redactor;
use crate::repetition::{self, find_loop};
use crate::syntax::SyntaxCheck;
use crate::text;
use crate::tools::{
    ErrorClass, ExternalSpec, LOAD_TOOLS, Limits, ToolEnv, ToolOutput, ToolRegistry,
    default_registry, is_background, run_user_command,
};
use crate::verify::{self, Verification, VerificationStatus, VerificationTracker};
use crate::workspace::Workspace;

pub const SYSTEM_PROMPT: &str = "You are Whim, a local coding agent. \
Use tools to inspect, edit, and verify in the workspace before answering. \
Prefer exact minimal edits and check results. Be concise. \
If the task asks for only a value or a specific format, your final reply must be exactly that, with no explanation.";

/// Sent once when a task is about to end with changes that nothing has tested.
const VERIFY_NOTE: &str = "[whim] You changed files, but no test ran after the last change. \
Run the tests, or a command that exercises the change if there are none, and fix what fails. \
Check that every part of the request is done. Then give your complete final answer.";

/// Retries per task after the server rejects a malformed tool call.
const MAX_MALFORMED_RETRIES: u32 = 2;

/// Times per task the model is asked to continue a text reply that the output
/// token limit cut off. Real-model runs ended tasks on such replies while the
/// model was still explaining what it was about to do.
const MAX_LENGTH_CONTINUATIONS: u32 = 3;

fn length_continuation_note(completion_tokens: u64, only_reasoning: bool) -> String {
    let after = if completion_tokens > 0 {
        format!(" after {completion_tokens} tokens")
    } else {
        String::new()
    };
    if only_reasoning {
        format!(
            "[whim] Your reply was cut off by the output token limit{after} while you were still reasoning, before any answer or tool call. Think more briefly, then answer or call a tool."
        )
    } else {
        format!(
            "[whim] Your reply was cut off by the output token limit{after}. Continue from where it stopped without repeating it. Keep each reply short, and call a tool when you are ready to act."
        )
    }
}

/// Failed runs of the user's check in one task before Whim gives up.
const MAX_CHECK_RUNS: u32 = 8;
/// Failed runs in a row with no file change in between before Whim gives up.
const MAX_STALLED_CHECKS: u32 = 2;
/// A full test suite can take longer than the limit for a model's command.
const CHECK_TIMEOUT: Duration = Duration::from_secs(900);

const MALFORMED_TOOL_CALL_NOTE: &str = "[whim] Your last tool call was rejected before it ran: \
its arguments were not valid JSON (they may have been cut off by the output token limit). \
Nothing was executed. Send the tool call again with complete, valid JSON arguments; \
for long content, make several smaller edits instead of one large one.";

/// True for a server error that means "the model's tool-call arguments could
/// not be parsed" (llama.cpp returns HTTP 500 with such a message). Other
/// provider errors still end the run.
pub fn is_malformed_tool_call(e: &ProviderError) -> bool {
    let ProviderError::Http { status, detail } = e else {
        return false;
    };
    let d = detail.to_ascii_lowercase();
    (400..600).contains(status)
        && (d.contains("tool call") || d.contains("tool_call"))
        && (d.contains("parse") || d.contains("json"))
}

const CUT_OFF_ARGS_HINT: &str = " (the response reached the output token limit, so the arguments \
were cut off; send a shorter call, for example write a large file in several smaller edits)";

/// Starts the user message that replaces history after `summarize_history`.
pub const SUMMARY_MARKER: &str = "[whim] Summary of the conversation so far";

const SUMMARY_PROMPT: &str = "Write a summary of this conversation so far that lets you continue \
the work without the earlier messages. Include: the user's goals and constraints; decisions made; \
files read or changed and what changed; commands run and their results (exact error messages \
that still matter); the current state; and the remaining next steps. Use short bullet points. \
Do not call tools.";

/// Bounds in bytes for one page of `read` output.
const MIN_READ_PAGE: usize = 4_000;
const MAX_READ_PAGE: usize = 16_000;

const UNKNOWN_RESULT: &str = "[whim] result unknown: the session ended before this tool call finished. \
Verify the workspace state before retrying it.";

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub max_turns: u32,
    pub budget: ContextBudget,
    pub inline_obs_limit: usize,
    pub limits: Limits,
    pub persist: bool,
    pub system_prompt: String,
    /// Extra command prefixes (e.g. `just test`) that count as test runs for
    /// verification, in addition to the built-in list.
    pub test_commands: Vec<String>,
    /// When a final turn has no `content` but finished reasoning text, use the
    /// reasoning as the answer (labelled as such). Reasoning channels are not
    /// guaranteed to hold user-facing text, so this is off unless enabled; the CLI
    /// enables it by default only for local (loopback) model servers.
    pub reasoning_answer: bool,
    /// When the task asks for only a value ("return only the endpoint") and the
    /// final reply looks like an explanation, ask the model once to restate its
    /// answer in the requested form. Costs at most one extra short turn.
    pub answer_format_retry: bool,
    /// When the model finishes with changes that no test has covered, ask it once
    /// to run one. Skipped when shell commands are not permitted.
    pub verify_nudge: bool,
    /// Parse a file after `edit` or `write` changed it and tell the model when
    /// the change broke it (see [`crate::syntax`]).
    pub syntax_check: bool,
    /// Most read-only tool calls (`read`, `find`, `read_obs`) from one model
    /// response that run at the same time. 1 runs every call in order, one at a time.
    pub max_parallel_tools: usize,
    /// A command the user wants to pass. When the model says it is done, Whim
    /// runs it and returns a failure to the model. It is the user's own command,
    /// so it needs no approval.
    pub until: Option<String>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_turns: 16,
            budget: ContextBudget::default(),
            inline_obs_limit: 3_600,
            limits: Limits::default(),
            persist: true,
            system_prompt: SYSTEM_PROMPT.to_string(),
            test_commands: Vec::new(),
            reasoning_answer: false,
            answer_format_retry: true,
            verify_nudge: true,
            syntax_check: true,
            max_parallel_tools: DEFAULT_PARALLEL_TOOLS,
            until: None,
        }
    }
}

/// Files larger than this are changed without showing a diff.
const MAX_DIFF_BYTES: u64 = 1024 * 1024;

/// Default cap on concurrent read-only tool calls.
pub const DEFAULT_PARALLEL_TOOLS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    /// The model hit its output token limit before finishing its answer.
    Truncated,
    TurnLimit,
    LoopDetected,
    /// The model finished, but the user's check still fails.
    CheckFailed,
    /// The model's output degenerated into a repeated block; generation was stopped.
    Repetition,
    ProviderError,
    Interrupted,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Completed => "completed",
            Status::Truncated => "truncated",
            Status::TurnLimit => "turn_limit",
            Status::LoopDetected => "loop_detected",
            Status::CheckFailed => "check_failed",
            Status::Repetition => "repetition",
            Status::ProviderError => "provider_error",
            Status::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentResult {
    pub status: Status,
    pub stop_reason: String,
    pub final_answer: String,
    /// True when `final_answer` came from the model's reasoning channel, not its content.
    pub answer_from_reasoning: bool,
    /// True when `final_answer` is the model's restatement after Whim asked it
    /// for only the requested value (see [`AgentConfig::answer_format_retry`]).
    pub answer_reformatted: bool,
    pub turns: u32,
    pub tool_calls: u32,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cache_n: u64,
    pub prompt_n: u64,
    pub guard_interventions: u32,
    pub compactions: u32,
    pub wall_ms: u64,
    pub session_id: String,
    pub events_path: Option<PathBuf>,
    /// What Whim observed about testing after the last change, independent of
    /// what the model claims in `final_answer`.
    pub verification: Verification,
    /// Present when the user gave a check (see [`AgentConfig::until`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<CheckReport>,
}

/// Runs of the user's check in one task.
#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub command: String,
    pub runs: u32,
    pub passed: bool,
    /// Failed runs in a row since the model last changed a file. What the check
    /// itself writes, such as reports, is not progress.
    #[serde(skip)]
    stalled: u32,
    /// Changes seen by the last run.
    #[serde(skip)]
    changes: Option<u32>,
}

/// Progress notifications for interactive front ends.
pub enum UiEvent<'a> {
    Text(&'a str),
    /// The model is generating (or the server is still reading the prompt).
    /// Carries only byte counts, never reasoning text.
    Generating(Progress),
    /// The model request for this turn has ended (successfully or not).
    GenerationDone,
    ToolStart {
        name: &'a str,
        args: &'a Value,
    },
    /// `edit` or `write` changed a file. Sent before that call's `ToolEnd`.
    /// `diff` is `None` when the file is binary or too large to compare.
    FileChanged {
        path: &'a str,
        created: bool,
        diff: Option<&'a Diff>,
    },
    ToolEnd {
        name: &'a str,
        output: &'a ToolOutput,
    },
    Notice(&'a str),
}

pub type Observer = Box<dyn FnMut(UiEvent<'_>) + Send>;

#[derive(Serialize, Deserialize)]
struct Transcript {
    version: u32,
    session_id: String,
    messages: Vec<Message>,
    active_tools: Vec<String>,
    /// Note for the model to read with the next task (e.g. after an undo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_note: Option<String>,
}

/// Session IDs become directory names, so only a conservative alphabet is allowed.
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The workspace while a background command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Snapshot {
    /// Its fingerprint.
    Known(u64),
    TooLarge,
}

impl Snapshot {
    fn take(ws: &Workspace) -> Self {
        verify::workspace_fingerprint(ws).map_or(Self::TooLarge, Self::Known)
    }
}

pub struct Agent {
    ws: Workspace,
    provider: Box<dyn Provider>,
    pub config: AgentConfig,
    registry: ToolRegistry,
    planning: bool,
    pub permissions: PermissionPolicy,
    obs: ObservationStore,
    guard: LoopGuard,
    verify: VerificationTracker,
    events: EventLog,
    messages: Vec<Message>,
    session_dir: Option<PathBuf>,
    redactor: Redactor,
    cancel: Arc<AtomicBool>,
    observer: Option<Observer>,
    /// Active tools from a resumed transcript that are not registered (yet),
    /// e.g. MCP tools whose servers start after the transcript is loaded.
    restored_active: Vec<String>,
    checkpoints: Checkpoints,
    pending_note: Option<String>,
    /// Images to send with the next task.
    pending_images: Vec<Image>,
    jobs: JobStore,
    /// The workspace after the last tool call, kept while a background
    /// command may change files at any time.
    background: Option<Snapshot>,
    syntax: SyntaxCheck,
    calibration: Calibration,
    /// Bytes of `read` output kept whole in the current turn.
    inline_read_bytes: usize,
    /// False once the provider has refused reasoning in the request.
    return_reasoning: bool,
}

/// Estimated prompt size against the budget, for display.
#[derive(Debug, Clone, Copy)]
pub struct ContextUsage {
    pub estimated_tokens: usize,
    pub budget_tokens: usize,
    pub messages: usize,
    /// Factor applied to the byte-based estimate, learned from provider usage.
    pub scale: f64,
}

pub(crate) fn prepare_whim_dir(ws: &Workspace) -> io::Result<PathBuf> {
    let dir = ws.root().join(".whim");
    fs::create_dir_all(&dir)?;
    let real = fs::canonicalize(&dir)?;
    if !ws.contains(&real) {
        return Err(io::Error::other(".whim escapes the workspace"));
    }
    fs::create_dir_all(dir.join("sessions"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    // Keep session data (prompts, tool output) out of version control.
    let gi = dir.join(".gitignore");
    if !gi.exists() {
        use std::io::Write;
        if let Ok(mut file) = fs::File::create_new(gi) {
            let _ = file.write_all(b"*\n");
        }
    }
    Ok(dir)
}

fn denied_check(rule: &str) -> String {
    format!("the check matches the denied command `{rule}`")
}

enum Check {
    Passed,
    /// Carries the message for the model.
    Failed(String),
    /// Not run, because it matches this deny rule.
    Denied(String),
    Interrupted,
}

impl Agent {
    pub fn new(
        workspace: &Path,
        provider: Box<dyn Provider>,
        config: AgentConfig,
        permissions: PermissionPolicy,
        redactor: Redactor,
    ) -> io::Result<Self> {
        Self::build(workspace, provider, config, permissions, redactor, None)
    }

    /// Resume a persisted session. Tool calls that started but never recorded a
    /// result are reconciled as "unknown", never re-executed.
    pub fn resume(
        workspace: &Path,
        provider: Box<dyn Provider>,
        config: AgentConfig,
        permissions: PermissionPolicy,
        redactor: Redactor,
        session_id: &str,
    ) -> io::Result<Self> {
        if !valid_session_id(session_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid session id",
            ));
        }
        Self::build(
            workspace,
            provider,
            AgentConfig {
                persist: true,
                ..config
            },
            permissions,
            redactor,
            Some(session_id),
        )
    }

    fn build(
        workspace: &Path,
        provider: Box<dyn Provider>,
        config: AgentConfig,
        permissions: PermissionPolicy,
        redactor: Redactor,
        resume: Option<&str>,
    ) -> io::Result<Self> {
        let ws = Workspace::new(workspace)?;
        let session_id = resume.map(str::to_string).unwrap_or_else(new_session_id);
        let session_dir = if config.persist {
            let dir = prepare_whim_dir(&ws)?.join("sessions").join(&session_id);
            if resume.is_some() && !dir.join("transcript.json").is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no transcript for session {session_id}"),
                ));
            }
            fs::create_dir_all(&dir)?;
            Some(dir)
        } else {
            None
        };
        let events = EventLog::new(
            session_id.clone(),
            session_dir.as_ref().map(|d| d.join("events.jsonl")),
            redactor.clone(),
        )?;
        let obs = ObservationStore::new(
            session_dir.as_ref().map(|d| d.join("obs")),
            config.inline_obs_limit,
        );
        let checkpoint_dir = session_dir.as_ref().map(|d| d.join("checkpoints"));
        let mut agent = Self {
            ws,
            provider,
            registry: default_registry(),
            planning: false,
            permissions,
            obs,
            guard: LoopGuard::default(),
            verify: VerificationTracker::new(config.test_commands.clone()),
            events,
            messages: vec![Message::system(config.system_prompt.clone())],
            session_dir,
            redactor,
            cancel: Arc::new(AtomicBool::new(false)),
            observer: None,
            restored_active: Vec::new(),
            calibration: Calibration::default(),
            inline_read_bytes: 0,
            return_reasoning: true,
            checkpoints: Checkpoints::open(checkpoint_dir),
            pending_note: None,
            pending_images: Vec::new(),
            jobs: JobStore::default(),
            background: None,
            syntax: SyntaxCheck::default(),
            config,
        };
        if resume.is_some() {
            agent.load_transcript()?;
        }
        Ok(agent)
    }

    pub fn set_observer(&mut self, observer: Observer) {
        self.observer = Some(observer);
    }

    /// Setting this flag interrupts the current model request or tool.
    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub fn session_id(&self) -> &str {
        &self.events.session_id
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn workspace(&self) -> &Workspace {
        &self.ws
    }

    /// Commands running in the background. They end with the agent.
    pub fn jobs(&self) -> &JobStore {
        &self.jobs
    }

    /// Record file changes a background command made since the last look, so a
    /// test run from before them does not count as verification.
    fn note_background_changes(&mut self) {
        let Some(before) = self.background else {
            return;
        };
        // Asked first: a command may change a file and end while we look.
        let running = self.jobs.running() > 0;
        let now = match before {
            Snapshot::Known(_) => Snapshot::take(&self.ws),
            Snapshot::TooLarge => Snapshot::TooLarge,
        };
        match now {
            Snapshot::TooLarge => self.verify.background_unknown(),
            Snapshot::Known(_) if now != before => self.verify.background_change(),
            Snapshot::Known(_) => {}
        }
        self.background = running.then_some(now);
    }

    pub fn active_tools(&self) -> Vec<&str> {
        self.registry.names(true)
    }

    /// A transcript alone must never trigger a deferred connection.
    pub fn defer_mcp(&mut self, cfg: McpServerConfig) {
        self.registry.deferred.push(DeferredServer::new(cfg));
    }

    fn discover_mcp(&mut self, requested: Vec<McpServerConfig>) -> Vec<String> {
        let mut failed = Vec::new();
        for report in mcp::start_cancellable(requested, self.ws.root(), Some(&self.cancel)) {
            let ms = report.elapsed.as_millis() as u64;
            match report.result {
                Ok(c) => {
                    self.registry.deferred.retain(|s| s.cfg.name != report.name);
                    // Only activate this request's selection, even after resume.
                    let rejected = self.registry.add_external(c.specs());
                    self.events.emit(
                        "mcp_server",
                        json!({
                            "server": report.name, "ok": true, "deferred": true, "ms": ms,
                            "protocol": c.protocol, "tools": c.tools.len() - rejected.len(),
                            "skipped": c.skipped.len() + rejected.len()
                        }),
                    );
                }
                Err(e) => {
                    self.events.emit(
                        "mcp_server",
                        json!({
                            "server": report.name, "ok": false, "deferred": true, "ms": ms,
                            "error": self.redactor.text(&e)
                        }),
                    );
                    // Server diagnostics can contain local paths or credentials.
                    failed.push(report.name);
                }
            }
        }
        failed
    }

    /// Register external (e.g. MCP) tools. Tools a resumed session had active
    /// are re-activated. Returns names that were refused because they clash
    /// with an existing tool.
    pub fn add_external_tools(&mut self, specs: Vec<ExternalSpec>) -> Vec<String> {
        let rejected = self.registry.add_external(specs);
        if !self.restored_active.is_empty() {
            let names = std::mem::take(&mut self.restored_active);
            let (_, missing) = self.registry.activate(&names);
            self.restored_active = missing;
        }
        rejected
    }

    /// Append an entry to the session's event log.
    pub fn log_event(&mut self, kind: &str, data: Value) {
        self.events.emit(kind, data);
    }

    /// File changes that `undo` can revert, oldest first.
    pub fn checkpoints(&self) -> Vec<&Checkpoint> {
        self.checkpoints.list()
    }

    /// Revert the file changes Whim's `edit`/`write` tools made in the most
    /// recent task that changed files. The model is told with the next task.
    pub fn undo(&mut self, force: bool) -> Result<UndoReport, String> {
        self.restore(force, None, None)
    }

    pub fn restore(
        &mut self,
        force: bool,
        file: Option<&str>,
        through: Option<u32>,
    ) -> Result<UndoReport, String> {
        let r = self.checkpoints.restore(&self.ws, force, file, through)?;
        self.events.emit(
            "undo",
            json!({"task": r.task, "restored": r.restored, "removed": r.removed, "commands": r.commands, "force": force, "warnings": r.warnings}),
        );
        let note = r.model_note();
        self.pending_note = Some(match self.pending_note.take() {
            Some(prev) => format!("{prev}\n{note}"),
            None => note,
        });
        self.persist_transcript();
        Ok(r)
    }

    /// Send an image with the next task.
    pub fn attach_image(&mut self, image: Image) -> Result<(), String> {
        if self.pending_images.len() >= MAX_IMAGES {
            return Err(format!("at most {MAX_IMAGES} images can be sent at once"));
        }
        if let Some(dir) = &self.session_dir {
            image
                .save(&self.ws, &dir.join("images"))
                .map_err(|e| format!("cannot store image {}: {e}", image.name))?;
        }
        self.pending_images.push(image);
        Ok(())
    }

    /// Where this session is saved, unless persistence is off.
    pub(crate) fn session_dir(&self) -> Option<&Path> {
        self.session_dir.as_deref()
    }

    pub(crate) fn redactor(&self) -> Redactor {
        self.redactor.clone()
    }

    /// Change the model's reasoning effort from the next request on.
    pub fn set_effort(&mut self, effort: Option<&str>) -> bool {
        self.provider.set_effort(effort)
    }

    /// Take images out of the history, leaving a note where they were. Returns
    /// whether there were any.
    fn drop_images(&mut self, why: &str) -> bool {
        let mut any = false;
        for m in &mut self.messages {
            for image in std::mem::take(&mut m.images) {
                any = true;
                let c = m.content.get_or_insert_with(String::new);
                c.push_str(&format!("\n[whim] image {} {why}", image.name));
            }
        }
        any
    }

    /// Forget the conversation (keeps the session's log and permissions).
    pub fn reset(&mut self) {
        self.messages.truncate(1);
        self.pending_images.clear();
        self.guard = LoopGuard::default();
        self.persist_transcript();
    }

    /// The current estimated prompt size (system prompt, history and active
    /// tool schemas), calibrated against the provider's reported usage.
    pub fn context_usage(&self) -> ContextUsage {
        let raw = estimate_schema_tokens(&self.registry.active_schemas())
            + estimate_messages_tokens(&self.messages);
        ContextUsage {
            estimated_tokens: self.calibration.apply(raw),
            budget_tokens: self.config.budget.max_tokens,
            messages: self.messages.len(),
            scale: self.calibration.scale(),
        }
    }

    /// Run deterministic compaction now, down to the budget's target ratio,
    /// protecting only the latest step.
    pub fn compact_now(&mut self) -> CompactionReport {
        let schemas = self.registry.active_schemas();
        let target = ((self.config.budget.max_tokens as f64 * self.config.budget.target_ratio)
            as usize)
            .min(self.context_usage().estimated_tokens / 2);
        let rep = self.config.budget.compact_to(
            &mut self.messages,
            &schemas,
            &mut self.obs,
            self.calibration.scale(),
            target,
            false,
        );
        self.after_compaction(0, &rep, "manual");
        rep
    }

    /// Ask the model to summarize the conversation, then replace the history
    /// with that summary. The full earlier transcript is kept in the
    /// observation store and the summary names the id to `read`. `focus` is
    /// an optional instruction about what the summary should keep.
    pub fn summarize_history(&mut self, focus: Option<&str>) -> Result<CompactionReport, String> {
        if !self.messages.iter().any(|m| m.role == Role::Assistant) {
            return Err("nothing to summarize yet".into());
        }
        self.cancel.store(false, Ordering::SeqCst);
        let before = self.context_usage().estimated_tokens;
        // Make sure the summary request itself fits.
        let mut request = self.messages.clone();
        let target =
            (self.config.budget.max_tokens as f64 * self.config.budget.target_ratio) as usize;
        self.config.budget.compact_to(
            &mut request,
            &[],
            &mut self.obs,
            self.calibration.scale(),
            target,
            false,
        );
        let mut ask = SUMMARY_PROMPT.to_string();
        if let Some(f) = focus.map(str::trim).filter(|f| !f.is_empty()) {
            ask.push_str(&format!("\nPay particular attention to: {f}"));
        }
        // A trailing summary message waiting for the next task is merged, not duplicated.
        match request.last_mut() {
            Some(m) if m.role == Role::User => {
                let c = m.content.get_or_insert_with(String::new);
                c.push_str("\n\n");
                c.push_str(&ask);
            }
            _ => request.push(Message::user(ask)),
        }
        let resp = self
            .provider
            .complete(&request, &[], &mut |_| {}, Some(&self.cancel))
            .map_err(|e| format!("summary request failed: {e}"))?;
        let mut summary = resp.content.trim().to_string();
        if summary.is_empty() && self.config.reasoning_answer && resp.finish_reason != "length" {
            summary = resp.reasoning.trim().to_string();
        }
        if summary.is_empty() {
            return Err("the model returned an empty summary".into());
        }
        // Keep the full transcript retrievable.
        let record: String = self.messages[1..]
            .iter()
            .filter_map(|m| serde_json::to_string(m).ok())
            .collect::<Vec<_>>()
            .join("\n");
        let reference = self
            .obs
            .store(&record)
            .map(|id| {
                format!(
                    " (earlier messages were replaced by this summary; full record: read path={id})"
                )
            })
            .unwrap_or_default();
        let removed = self.messages.len() - 1;
        self.messages.truncate(1);
        self.messages.push(Message::user(format!(
            "{SUMMARY_MARKER}{reference}:\n\n{summary}"
        )));
        self.guard = LoopGuard::default();
        let rep = CompactionReport {
            elided_messages: removed,
            tokens_before: before,
            tokens_after: self.context_usage().estimated_tokens,
            ..Default::default()
        };
        self.after_compaction(0, &rep, "summary");
        Ok(rep)
    }

    fn fail_provider(&mut self, r: &mut AgentResult, turn: u32, e: ProviderError) {
        if matches!(e, ProviderError::Interrupted) {
            r.status = Status::Interrupted;
            r.stop_reason = "interrupted".into();
            return;
        }
        // A model without vision refuses every request that has an image in it,
        // so an image it can't take must not stay in the conversation.
        if let ProviderError::Http { status, detail } = &e
            && compat::refuses_images(*status, detail)
            && self.drop_images("was refused by the model server and is no longer attached")
        {
            self.notify(UiEvent::Notice(
                "the model server refused the image; it was removed from the conversation",
            ));
        }
        r.status = Status::ProviderError;
        r.stop_reason = e.to_string();
        r.final_answer = format!("Provider error: {e}");
        self.events
            .emit("error", json!({"turn": turn, "error": e.to_string()}));
    }

    fn after_compaction(&mut self, turn: u32, rep: &CompactionReport, reason: &str) {
        if !rep.changed() {
            return;
        }
        self.events.emit(
            "compaction",
            json!({
                "turn": turn,
                "reason": reason,
                "count": rep.count(),
                "outputs": rep.outputs,
                "arguments": rep.arguments,
                "reasoning": rep.reasoning,
                "elided_messages": rep.elided_messages,
                "tokens_before": rep.tokens_before,
                "tokens_after": rep.tokens_after,
                "budget": self.config.budget.max_tokens,
            }),
        );
        self.persist_transcript();
    }

    fn notify(&mut self, ev: UiEvent<'_>) {
        if let Some(o) = self.observer.as_mut() {
            o(ev);
        }
    }

    fn load_transcript(&mut self) -> io::Result<()> {
        let dir = self
            .session_dir
            .clone()
            .ok_or_else(|| io::Error::other("no session dir"))?;
        let raw = fs::read(dir.join("transcript.json"))?;
        let t: Transcript = serde_json::from_slice(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if t.messages.first().map(|m| m.role) != Some(Role::System) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "transcript does not start with a system message",
            ));
        }
        let mut msgs = reconcile(t.messages);
        for m in msgs.iter_mut().filter(|m| !m.images.is_empty()) {
            let (kept, lost): (Vec<_>, Vec<_>) = std::mem::take(&mut m.images)
                .into_iter()
                .map(|mut i| (i.restore(&self.ws, &dir.join("images")), i))
                .partition(|(ok, _)| *ok);
            m.images = kept.into_iter().map(|(_, i)| i).collect();
            for (_, i) in lost {
                let c = m.content.get_or_insert_with(String::new);
                c.push_str(&format!("\n[whim] image {} is no longer available", i.name));
            }
        }
        // Always use the current system prompt (it may have changed between versions).
        msgs[0] = Message::system(self.config.system_prompt.clone());
        self.messages = msgs;
        let (_, missing) = self.registry.activate(&t.active_tools);
        self.restored_active = missing;
        self.pending_note = t.pending_note;
        self.events
            .emit("session_resume", json!({"messages": self.messages.len()}));
        Ok(())
    }

    /// Reasoning models expect the thinking behind a tool call to come back with
    /// its result; without it they start their reasoning over at every step.
    fn reasoning_to_return(&self, resp: &ModelResponse) -> Option<Reasoning> {
        if !self.return_reasoning {
            return None;
        }
        if !resp.reasoning_items.is_empty() {
            return Some(Reasoning::Items(resp.reasoning_items.clone()));
        }
        if resp.reasoning.trim().is_empty() {
            return None;
        }
        let text = self.redactor.text(&resp.reasoning);
        Some(if resp.plain_reasoning {
            Reasoning::Plain(text)
        } else {
            Reasoning::Content(text)
        })
    }

    /// Remove reasoning from the history. Returns whether there was any.
    fn drop_reasoning(&mut self) -> bool {
        let mut any = false;
        for m in &mut self.messages {
            any |= m.reasoning.take().is_some();
        }
        any
    }

    fn persist_transcript(&self) {
        let Some(dir) = &self.session_dir else { return };
        let messages: Vec<Message> = self
            .messages
            .iter()
            .map(|m| Message {
                content: m.content.as_deref().map(|c| self.redactor.text(c)),
                reasoning: m
                    .reasoning
                    .as_ref()
                    .map(|r| r.map(|t| self.redactor.text(t))),
                ..m.clone()
            })
            .collect();
        let t = Transcript {
            version: 1,
            session_id: self.events.session_id.clone(),
            messages,
            active_tools: self
                .registry
                .names(true)
                .into_iter()
                .map(str::to_string)
                .collect(),
            pending_note: self.pending_note.clone(),
        };
        if let Ok(data) = serde_json::to_vec(&t) {
            let _ = fileio::atomic_write(&self.ws, &dir.join("transcript.json"), &data);
        }
    }

    /// Use a separate allowlisted registry, so even guessed tool names fail.
    pub fn plan(&mut self, task: &str) -> AgentResult {
        let saved = std::mem::replace(&mut self.registry, ToolRegistry::planning());
        let previous_guard = std::mem::take(&mut self.guard);
        self.planning = true;
        let result = self.run(&format!("Plan only. Inspect with read and find. Propose steps, affected files, risks and verification. Do not implement changes.\n\n{task}"));
        self.registry = saved;
        self.guard = previous_guard;
        self.planning = false;
        self.persist_transcript();
        result
    }

    /// Run one user task to completion (or a stop condition). Can be called
    /// repeatedly; the conversation continues across calls.
    pub fn run(&mut self, task: &str) -> AgentResult {
        let t0 = Instant::now();
        self.cancel.store(false, Ordering::SeqCst);
        self.verify.reset();
        self.guard.new_task();
        self.checkpoints.begin(task);
        self.background = (self.jobs.running() > 0).then(|| Snapshot::take(&self.ws));
        // Reasoning only helps within the task it belongs to.
        self.drop_reasoning();
        let content = match self.pending_note.take() {
            Some(note) => format!("{note}\n\n{task}"),
            None => task.to_string(),
        };
        match self.messages.last_mut() {
            // A summary from `summarize_history` waits for the next task; join
            // them so user and assistant messages keep alternating.
            Some(m)
                if m.role == Role::User
                    && m.content
                        .as_deref()
                        .is_some_and(|c| c.starts_with(SUMMARY_MARKER)) =>
            {
                let c = m.content.get_or_insert_with(String::new);
                c.push_str("\n\n---\n\n");
                c.push_str(&content);
            }
            _ => self.messages.push(Message::user(content)),
        }
        if !self.pending_images.is_empty()
            && let Some(m) = self.messages.last_mut()
        {
            m.images.append(&mut self.pending_images);
        }
        self.events.emit(
            "task",
            json!({"task": task, "workspace": self.ws.root().display().to_string()}),
        );

        let mut r = AgentResult {
            status: Status::TurnLimit,
            stop_reason: "max_turns".into(),
            final_answer: String::new(),
            answer_from_reasoning: false,
            answer_reformatted: false,
            turns: 0,
            tool_calls: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            cache_n: 0,
            prompt_n: 0,
            guard_interventions: 0,
            compactions: 0,
            wall_ms: 0,
            session_id: self.events.session_id.clone(),
            events_path: self.events.path().map(Path::to_path_buf),
            verification: self.verify.report(),
            check: (!self.planning)
                .then(|| self.config.until.clone())
                .flatten()
                .map(|command| CheckReport {
                    command,
                    runs: 0,
                    passed: false,
                    stalled: 0,
                    changes: None,
                }),
        };
        let guard_start = self.guard.interventions;
        let mut malformed_retries = 0u32;
        let mut length_continuations = 0u32;
        // The answer given before Whim asked for a test run, kept in case the
        // check itself does not end in one.
        let mut unchecked_answer: Option<(u32, String)> = None;

        'turns: for turn in 1..=self.config.max_turns {
            self.inline_read_bytes = 0;
            r.turns = turn;
            if self.cancel.load(Ordering::SeqCst) {
                r.status = Status::Interrupted;
                r.stop_reason = "interrupted".into();
                break;
            }
            let schemas = self.registry.active_schemas();
            let rep = self.config.budget.compact(
                &mut self.messages,
                &schemas,
                &mut self.obs,
                self.calibration.scale(),
            );
            if rep.changed() {
                r.compactions += rep.count() as u32;
                self.after_compaction(turn, &rep, "budget");
            }
            let tool_names: Vec<&str> = schemas
                .iter()
                .filter_map(|s| s["function"]["name"].as_str())
                .collect();
            self.events.emit(
                "turn_start",
                json!({"turn": turn, "active_tools": tool_names}),
            );

            let mut overflow_retries = 0u32;
            let (mut resp, sent_raw) = loop {
                let sent_raw =
                    estimate_schema_tokens(&schemas) + estimate_messages_tokens(&self.messages);
                let observer = &mut self.observer;
                let mut notices = Vec::new();
                let mut on_text = |ev: StreamEvent<'_>| {
                    if let StreamEvent::Notice(n) = ev {
                        notices.push(n.to_string());
                    }
                    if let Some(o) = observer.as_mut() {
                        match ev {
                            StreamEvent::Text(t) => o(UiEvent::Text(t)),
                            StreamEvent::Progress(p) => o(UiEvent::Generating(p)),
                            StreamEvent::Notice(n) => o(UiEvent::Notice(n)),
                        }
                    }
                };
                let result = self.provider.complete(
                    &self.messages,
                    &schemas,
                    &mut on_text,
                    Some(&self.cancel),
                );
                self.notify(UiEvent::GenerationDone);
                for n in notices {
                    self.events
                        .emit("provider_retry", json!({"turn": turn, "note": n}));
                }
                let err = match result {
                    Ok(resp) => break (resp, sent_raw),
                    Err(e) => e,
                };
                if let ProviderError::Http { status, detail } = &err
                    && overflow_retries < 2
                    && is_context_overflow(*status, detail)
                {
                    // The server's window is smaller than the configured budget.
                    // Learn a smaller budget for this session and retry once more
                    // with the history cut harder (only the latest step protected).
                    overflow_retries += 1;
                    let sent = self.calibration.apply(sent_raw);
                    let learned = (sent * 8 / 10).max(1024);
                    if learned < self.config.budget.max_tokens {
                        self.config.budget.max_tokens = learned;
                    }
                    let ratio = if overflow_retries == 1 { 0.6 } else { 0.35 };
                    let target = ((sent as f64 * ratio) as usize).min(
                        (self.config.budget.max_tokens as f64 * self.config.budget.target_ratio)
                            as usize,
                    );
                    let rep = self.config.budget.compact_to(
                        &mut self.messages,
                        &schemas,
                        &mut self.obs,
                        self.calibration.scale(),
                        target,
                        false,
                    );
                    self.events.emit(
                        "context_overflow",
                        json!({"turn": turn, "status": status, "estimated_tokens": sent, "new_budget": self.config.budget.max_tokens, "compacted": rep.count()}),
                    );
                    if rep.changed() {
                        r.compactions += rep.count() as u32;
                        self.after_compaction(turn, &rep, "overflow");
                        let msg = format!(
                            "the model server rejected the prompt as too long (~{sent} tokens); compacted history to ~{} tokens and retrying (context budget now {})",
                            rep.tokens_after, self.config.budget.max_tokens
                        );
                        self.notify(UiEvent::Notice(&msg));
                        continue;
                    }
                }
                if let ProviderError::Http { status, detail } = &err
                    && matches!(status, 400 | 422)
                    && detail.contains("reasoning")
                    && self.drop_reasoning()
                {
                    // Some APIs return reasoning but do not accept it back.
                    self.return_reasoning = false;
                    self.events.emit(
                        "reasoning_rejected",
                        json!({"turn": turn, "status": status}),
                    );
                    continue;
                }
                if is_malformed_tool_call(&err) && malformed_retries < MAX_MALFORMED_RETRIES {
                    // The server could not parse the model's tool call (typically
                    // JSON cut off by max_tokens). Nothing ran; tell the model and
                    // let it try again instead of ending the task.
                    malformed_retries += 1;
                    self.events.emit(
                        "malformed_tool_call",
                        json!({"turn": turn, "retry": malformed_retries, "error": text::head(&err.to_string(), 300)}),
                    );
                    self.notify(UiEvent::Notice(
                        "the model sent a tool call the server could not parse; asking it to resend",
                    ));
                    self.messages.push(Message::user(MALFORMED_TOOL_CALL_NOTE));
                    self.persist_transcript();
                    continue 'turns;
                }
                if !matches!(err, ProviderError::Interrupted)
                    && unchecked_answer
                        .as_ref()
                        .is_some_and(|(t, _)| t + 1 == turn)
                {
                    // Only the request for a check failed. The task itself had
                    // ended with an answer, so report that.
                    self.events
                        .emit("error", json!({"turn": turn, "error": err.to_string()}));
                    self.messages.pop();
                    r.status = Status::Completed;
                    r.stop_reason = format!("stop (no check: {err})");
                    break 'turns;
                }
                self.fail_provider(&mut r, turn, err);
                break 'turns;
            };
            self.calibration.observe(sent_raw, resp.usage.prompt_tokens);
            r.prompt_tokens += resp.usage.prompt_tokens;
            r.completion_tokens += resp.usage.completion_tokens;
            r.cache_n += resp.usage.cache_n;
            r.prompt_n += resp.usage.prompt_n;
            self.events.emit(
                "llm_response",
                json!({
                    "turn": turn,
                    "prompt_tokens": resp.usage.prompt_tokens,
                    "completion_tokens": resp.usage.completion_tokens,
                    "cache_n": resp.usage.cache_n,
                    "prompt_n": resp.usage.prompt_n,
                    "tool_call_count": resp.tool_calls.len(),
                    "finish_reason": resp.finish_reason,
                    "content_preview": text::head(&resp.content, 240),
                    "reasoning_chars": resp.reasoning.chars().count(),
                }),
            );

            if resp.finish_reason == FINISH_REPETITION {
                // Keep one copy of the looping text. Tool calls from a looping
                // response are incomplete or degenerate and are never executed.
                let kept = repetition::collapse(&resp.content);
                let detail = if let Some(l) = find_loop(resp.content.as_bytes()) {
                    l.describe()
                } else if let Some(l) = find_loop(resp.reasoning.as_bytes()) {
                    format!("{} in its reasoning", l.describe())
                } else {
                    "model tool-call arguments repeated the same block".into()
                };
                self.events.emit(
                    "repetition",
                    json!({"turn": turn, "detail": detail, "dropped_tool_calls": resp.tool_calls.len()}),
                );
                let notice = format!("[whim] stopped: {detail}");
                self.notify(UiEvent::Notice(&notice));
                let kept = kept.trim().to_string();
                self.messages.push(Message::assistant(
                    (!kept.is_empty()).then(|| kept.clone()),
                    vec![],
                ));
                r.final_answer = kept;
                r.status = Status::Repetition;
                r.stop_reason = format!("{detail}; generation stopped early");
                break;
            }

            // A reply cut off by a limit the user did not choose is retried once
            // with more room. The same prompt is sent, so its prefix stays cached.
            if resp.finish_reason == "length"
                && (resp.tool_calls.is_empty()
                    || resp.tool_calls.iter().any(|tc| tc.parse_error.is_some()))
                && turn < self.config.max_turns
                && let Some(limit) = self.provider.raise_output_limit()
            {
                self.events.emit(
                    "output_limit_raised",
                    json!({"turn": turn, "max_tokens": limit}),
                );
                let notice = format!("the reply hit the output token limit; retrying with {limit}");
                self.notify(UiEvent::Notice(&notice));
                continue 'turns;
            }

            let content = (!resp.content.is_empty()).then(|| resp.content.clone());
            if resp.tool_calls.is_empty() {
                // Thinking models sometimes put their whole final answer in the
                // reasoning channel and leave `content` empty. Reasoning cut off by
                // max_tokens is unfinished thought, never an answer; finished reasoning
                // is used only when enabled, and is labelled.
                let only_reasoning =
                    resp.content.trim().is_empty() && !resp.reasoning.trim().is_empty();
                let usable = only_reasoning && resp.finish_reason != "length";
                let answer = if usable && self.config.reasoning_answer {
                    let a = resp.reasoning.trim().to_string();
                    self.events.emit(
                        "answer_from_reasoning",
                        json!({"turn": turn, "chars": a.chars().count()}),
                    );
                    r.answer_from_reasoning = true;
                    self.notify(UiEvent::Notice(
                        "answer taken from the model's reasoning output (it returned no answer text)",
                    ));
                    self.notify(UiEvent::Text(&a));
                    a
                } else {
                    if usable {
                        self.events.emit(
                            "reasoning_only_answer",
                            json!({"turn": turn, "chars": resp.reasoning.chars().count(), "used": false}),
                        );
                        self.notify(UiEvent::Notice(
                            "the model answered only in its reasoning output, which is not shown (enable --reasoning-answer on to use it)",
                        ));
                    }
                    resp.content.trim().to_string()
                };
                let stored = (!answer.is_empty()).then(|| answer.clone()).or(content);
                if resp.finish_reason == "length"
                    && length_continuations < MAX_LENGTH_CONTINUATIONS
                    && turn < self.config.max_turns
                {
                    // An unfinished reply is not an answer: keep what was
                    // written and let the model carry on.
                    length_continuations += 1;
                    self.events.emit(
                        "length_continue",
                        json!({"turn": turn, "continuation": length_continuations, "only_reasoning": only_reasoning}),
                    );
                    self.notify(UiEvent::Notice(
                        "the reply hit the output token limit; asking the model to continue",
                    ));
                    // Always an assistant turn, so roles keep alternating for
                    // chat templates that require it.
                    let kept = stored.unwrap_or_else(|| "[cut off]".to_string());
                    self.messages.push(Message::assistant(Some(kept), vec![]));
                    self.messages.push(Message::user(length_continuation_note(
                        resp.usage.completion_tokens,
                        only_reasoning,
                    )));
                    self.persist_transcript();
                    continue 'turns;
                }
                self.messages.push(Message::assistant(stored, vec![]));
                if resp.finish_reason != "length"
                    && let Some(check) = &mut r.check
                {
                    match self.run_check(turn, check) {
                        Check::Passed => {}
                        Check::Interrupted => {
                            r.final_answer = answer;
                            r.status = Status::Interrupted;
                            r.stop_reason = "interrupted".into();
                            break;
                        }
                        Check::Denied(rule) => {
                            r.final_answer = answer;
                            r.status = Status::CheckFailed;
                            r.stop_reason = denied_check(&rule);
                            break;
                        }
                        Check::Failed(note) => {
                            r.final_answer = answer;
                            let why = if check.stalled >= MAX_STALLED_CHECKS {
                                "and the model changed no file since the run before"
                            } else if check.runs >= MAX_CHECK_RUNS {
                                "too many times"
                            } else if turn >= self.config.max_turns {
                                "and no turns are left"
                            } else {
                                self.messages.push(Message::user(note));
                                self.persist_transcript();
                                continue 'turns;
                            };
                            r.status = Status::CheckFailed;
                            r.stop_reason = format!("the check failed {why}");
                            break;
                        }
                    }
                }
                if resp.finish_reason != "length"
                    && !answer.is_empty()
                    && unchecked_answer.is_none()
                    && turn + 1 < self.config.max_turns
                    && self.should_ask_for_test()
                {
                    self.events.emit("verify_nudge", json!({"turn": turn}));
                    self.notify(UiEvent::Notice(
                        "files changed but nothing was tested; asking the model to check its work",
                    ));
                    self.messages.push(Message::user(VERIFY_NOTE));
                    self.persist_transcript();
                    unchecked_answer = Some((turn, answer));
                    continue 'turns;
                }
                r.final_answer = answer;
                if resp.finish_reason == "length" {
                    r.status = Status::Truncated;
                    r.stop_reason = if only_reasoning {
                        "model output hit max_tokens while still reasoning (raise --max-tokens)"
                            .into()
                    } else {
                        "model output hit max_tokens".into()
                    };
                } else {
                    r.status = Status::Completed;
                    r.stop_reason = resp.finish_reason.clone();
                    if turn < self.config.max_turns {
                        self.retry_answer_format(turn, task, &mut r);
                    }
                }
                break;
            }

            if resp.finish_reason == "length" {
                // Output cut off by max_tokens mid-call leaves unparseable
                // arguments; say why, so the model sends a smaller call.
                for tc in &mut resp.tool_calls {
                    if let Some(err) = &mut tc.parse_error {
                        err.push_str(CUT_OFF_ARGS_HINT);
                    }
                }
            }
            let mut step = Message::assistant(
                content,
                resp.tool_calls.iter().map(ToolCall::to_msg).collect(),
            );
            step.reasoning = self.reasoning_to_return(&resp);
            self.messages.push(step);
            // Persist before running tools so a crash mid-tool is detectable on resume.
            self.persist_transcript();

            let mut halt: Option<(Status, String)> = None;
            let calls = &resp.tool_calls;
            let mut i = 0;
            while i < calls.len() {
                if let Some((_, reason)) = &halt {
                    let note = format!("[whim] skipped: run stopped ({reason})");
                    self.messages.push(Message::tool(calls[i].id.clone(), note));
                    i += 1;
                    continue;
                }
                if self.cancel.load(Ordering::SeqCst) {
                    for rest in &calls[i..] {
                        self.messages.push(Message::tool(
                            rest.id.clone(),
                            "[whim] interrupted by the user before this call ran",
                        ));
                    }
                    halt = Some((Status::Interrupted, "interrupted".into()));
                    break;
                }
                let end = self.parallel_batch_end(calls, i);
                if end - i > 1 {
                    let batch = &calls[i..end];
                    let texts = self.run_parallel_batch(turn, batch, &mut halt);
                    r.tool_calls += texts.iter().filter(|(_, attempted)| *attempted).count() as u32;
                    for (tc, (text, _)) in batch.iter().zip(texts) {
                        self.messages.push(Message::tool(tc.id.clone(), text));
                    }
                    i = end;
                    continue;
                }
                let tc = &calls[i];
                r.tool_calls += 1;
                let text = self.run_tool_call(turn, tc, &mut halt);
                self.messages.push(Message::tool(tc.id.clone(), text));
                i += 1;
            }
            self.persist_transcript();

            if let Some((status, reason)) = halt {
                r.status = status;
                r.stop_reason = reason.clone();
                if status == Status::LoopDetected {
                    r.final_answer = if resp.content.trim().is_empty() {
                        format!("Stopped by loop guard: {reason}")
                    } else {
                        resp.content.trim().to_string()
                    };
                }
                break 'turns;
            }
        }

        if r.final_answer.is_empty()
            && let Some((_, answer)) = unchecked_answer
        {
            r.final_answer = answer;
        }
        // The last turn may have been the one that fixed it.
        if r.status == Status::TurnLimit
            && let Some(check) = &mut r.check
        {
            match self.run_check(r.turns, check) {
                Check::Passed => {
                    r.status = Status::Completed;
                    r.stop_reason = "the check passed; no turns were left for an answer".into();
                }
                Check::Interrupted => {
                    r.status = Status::Interrupted;
                    r.stop_reason = "interrupted".into();
                }
                Check::Denied(rule) => {
                    r.status = Status::CheckFailed;
                    r.stop_reason = denied_check(&rule);
                }
                Check::Failed(_) => {
                    r.status = Status::CheckFailed;
                    r.stop_reason = "the check failed and no turns are left".into();
                }
            }
        }
        r.guard_interventions = self.guard.interventions - guard_start;
        r.wall_ms = t0.elapsed().as_millis() as u64;
        self.note_background_changes();
        r.verification = self.verify.report();
        self.persist_transcript();
        self.events.emit(
            "verification",
            json!({
                "status": r.verification.status.as_str(),
                "reason": r.verification.reason,
                "test_command": r.verification.test_command,
                "exit_code": r.verification.exit_code,
                "changes": r.verification.changes,
                "test_runs": r.verification.test_runs,
            }),
        );
        self.events.emit(
            "session_end",
            json!({
                "status": r.status.as_str(),
                "reason": r.stop_reason,
                "turns": r.turns,
                "tool_calls": r.tool_calls,
                "prompt_tokens": r.prompt_tokens,
                "completion_tokens": r.completion_tokens,
                "cache_n": r.cache_n,
                "prompt_n": r.prompt_n,
                "guard_interventions": r.guard_interventions,
                "compactions": r.compactions,
                "wall_ms": r.wall_ms,
            }),
        );
        r
    }

    /// Run the user's check and, when it fails, word the result for the model.
    fn run_check(&mut self, turn: u32, check: &mut CheckReport) -> Check {
        // The user's own command needs no approval, but a deny rule still wins.
        let denied = self.permissions.rules().denied(&check.command);
        if let Some(rule) = denied {
            return Check::Denied(rule);
        }
        self.note_background_changes();
        let shown = format!(
            "check: {}",
            text::clip(&text::printable(&check.command), 120)
        );
        self.notify(UiEvent::Notice(&shown));
        let limits = Limits {
            exec_timeout: CHECK_TIMEOUT,
            ..self.config.limits.clone()
        };
        let env = ToolEnv {
            ws: &self.ws,
            limits: &limits,
            obs: &self.obs,
            jobs: &self.jobs,
            cancel: Some(&self.cancel),
        };
        let mut out = run_user_command(&env, &check.command);
        out.text = self.redactor.text(&out.text);
        self.checkpoints.note_command(&self.ws);
        if out.error_class == ErrorClass::Interrupted {
            return Check::Interrupted;
        }
        check.runs += 1;
        check.passed = out.ok;
        let changes = self.verify.changes();
        check.stalled = if out.ok || check.changes != Some(changes) {
            0
        } else {
            check.stalled + 1
        };
        check.changes = Some(changes);
        self.verify.record_check(&check.command, &out);
        self.events.emit(
            "check",
            json!({"turn": turn, "command": check.command, "run": check.runs, "passed": out.ok, "exit_code": out.exit_code}),
        );
        let first = out.text.lines().next().unwrap_or("").to_string();
        self.notify(UiEvent::Notice(&format!(
            "check {}: {first}",
            if out.ok { "passed" } else { "failed" }
        )));
        if out.ok {
            return Check::Passed;
        }
        let (output, _) = self.obs.maybe_spill(&out.text);
        Check::Failed(format!(
            "[whim] The task is not finished: the user's check `{}` fails.\n{output}\n\nFix the cause without weakening the check. Whim runs it again when you give your final answer.",
            self.redactor.text(&check.command)
        ))
    }

    fn should_ask_for_test(&mut self) -> bool {
        self.note_background_changes();
        let can_run = match self.permissions.exec {
            Mode::Allow => true,
            Mode::Ask => {
                self.permissions.approver.is_some()
                    || !self.permissions.rules().allow_rules().is_empty()
            }
            Mode::Deny => false,
        };
        // Another test run can't settle what a background command does in a
        // workspace that is too large to compare.
        let pointless =
            self.background == Some(Snapshot::TooLarge) && self.verify.report().test_runs > 0;
        self.config.verify_nudge
            && can_run
            && !pointless
            && self.verify.report().status == VerificationStatus::Unverified
    }

    /// If the task asked for only a value and the final answer looks explained,
    /// ask the model once to restate it. The restatement replaces the answer only
    /// when it is a finished, non-empty text reply; otherwise the original stands
    /// and the follow-up is removed from the conversation.
    fn retry_answer_format(&mut self, turn: u32, task: &str, r: &mut AgentResult) {
        if !self.config.answer_format_retry
            || !answer_format::requests_bare_answer(task)
            || !answer_format::looks_explained(&r.final_answer)
        {
            return;
        }
        let turn = turn + 1;
        r.turns = turn;
        self.events
            .emit("answer_format_retry", json!({"turn": turn, "phase": "ask"}));
        self.notify(UiEvent::Notice(
            "the task asked for only the result; asking the model to restate its answer",
        ));
        self.messages
            .push(Message::user(answer_format::REFORMAT_PROMPT));
        // Same tool schemas as before, so a prompt cache on the server stays valid.
        let schemas = self.registry.active_schemas();
        let observer = &mut self.observer;
        let mut on_text = |ev: StreamEvent<'_>| {
            if let Some(o) = observer.as_mut() {
                match ev {
                    StreamEvent::Text(t) => o(UiEvent::Text(t)),
                    StreamEvent::Progress(p) => o(UiEvent::Generating(p)),
                    StreamEvent::Notice(n) => o(UiEvent::Notice(n)),
                }
            }
        };
        let outcome =
            self.provider
                .complete(&self.messages, &schemas, &mut on_text, Some(&self.cancel));
        self.notify(UiEvent::GenerationDone);
        let restated = match &outcome {
            Ok(resp) => {
                r.prompt_tokens += resp.usage.prompt_tokens;
                r.completion_tokens += resp.usage.completion_tokens;
                r.cache_n += resp.usage.cache_n;
                r.prompt_n += resp.usage.prompt_n;
                let text = resp.content.trim();
                (resp.tool_calls.is_empty() && resp.finish_reason != "length" && !text.is_empty())
                    .then(|| text.to_string())
            }
            Err(_) => None,
        };
        match restated {
            Some(text) => {
                self.events.emit(
                    "answer_format_retry",
                    json!({
                        "turn": turn,
                        "phase": "result",
                        "used": true,
                        "original": text::head(&r.final_answer, 400),
                        "answer": text::head(&text, 400),
                    }),
                );
                self.messages
                    .push(Message::assistant(Some(text.clone()), vec![]));
                r.final_answer = text;
                r.answer_reformatted = true;
            }
            None => {
                self.messages.pop();
                let why = match &outcome {
                    Ok(resp) if !resp.tool_calls.is_empty() => "tool_calls".to_string(),
                    Ok(resp) if resp.finish_reason == "length" => "max_tokens".to_string(),
                    Ok(_) => "empty".to_string(),
                    Err(e) => e.to_string(),
                };
                self.events.emit(
                    "answer_format_retry",
                    json!({"turn": turn, "phase": "result", "used": false, "reason": why}),
                );
            }
        }
    }

    /// End (exclusive) of the run of calls starting at `start` that may execute
    /// concurrently: consecutive, well-formed calls to parallel-safe tools. A call
    /// identical to an earlier one in the run ends it, so the loop guard sees the
    /// first result before deciding whether to allow the repeat.
    fn parallel_batch_end(&self, calls: &[ToolCall], start: usize) -> usize {
        if self.config.max_parallel_tools <= 1 {
            return start + 1;
        }
        let mut seen = HashSet::new();
        let mut end = start;
        for tc in &calls[start..] {
            if tc.parse_error.is_some()
                || !self.registry.is_parallel_safe(&tc.name)
                || !seen.insert(loop_guard::fingerprint(&tc.name, &tc.arguments))
            {
                break;
            }
            end += 1;
        }
        end.max(start + 1)
    }

    /// Run a batch of parallel-safe calls. Loop-guard checks, logging, UI events
    /// and result handling happen in call order on this thread, exactly as for
    /// sequential calls; only the tool handlers run concurrently. Returns, per call,
    /// the text for the model and whether it counts as an attempted call (false
    /// only for calls skipped because the run stopped).
    fn run_parallel_batch(
        &mut self,
        turn: u32,
        batch: &[ToolCall],
        halt: &mut Option<(Status, String)>,
    ) -> Vec<(String, bool)> {
        // Pre-checks in order. A guard stop ends the batch like it ends a sequential run.
        let mut pre: Vec<Option<String>> = Vec::with_capacity(batch.len());
        let mut runnable = Vec::new();
        for (k, tc) in batch.iter().enumerate() {
            if halt.is_some() {
                break;
            }
            match self.pre_tool(turn, tc, halt) {
                Ok(()) => {
                    pre.push(None);
                    runnable.push(k);
                }
                Err(text) => pre.push(Some(text)),
            }
        }
        for &k in &runnable {
            let tc = &batch[k];
            self.events.emit(
                "tool_start",
                json!({"turn": turn, "call_id": tc.id, "tool": tc.name, "args": tc.arguments, "parallel": runnable.len()}),
            );
        }

        let mut outputs: Vec<Option<ToolOutput>> = vec![None; batch.len()];
        let workers = self.config.max_parallel_tools.min(runnable.len()).max(1);
        let limits = self.tool_limits();
        let env = ToolEnv {
            ws: &self.ws,
            limits: &limits,
            obs: &self.obs,
            jobs: &self.jobs,
            cancel: Some(&self.cancel),
        };
        let registry = &self.registry;
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut done = Vec::new();
                        loop {
                            let j = next.fetch_add(1, Ordering::Relaxed);
                            let Some(&k) = runnable.get(j) else { break };
                            let tc = &batch[k];
                            done.push((
                                k,
                                registry.execute_read_only(&env, &tc.name, &tc.arguments),
                            ));
                        }
                        done
                    })
                })
                .collect();
            for h in handles {
                // Handlers already catch their own panics; a panic here would be a
                // bug in this loop, and the affected calls are reported below.
                if let Ok(done) = h.join() {
                    for (k, out) in done {
                        outputs[k] = Some(out);
                    }
                }
            }
        });

        let mut texts = Vec::with_capacity(batch.len());
        for (k, tc) in batch.iter().enumerate() {
            if let Some(Some(text)) = pre.get(k) {
                texts.push((text.clone(), true));
                continue;
            }
            let Some(out) = outputs[k].take() else {
                let attempted = pre.get(k).is_some();
                let text = match (attempted, &halt) {
                    (false, Some((_, reason))) => {
                        format!("[whim] skipped: run stopped ({reason})")
                    }
                    _ => format!("error: internal error in tool '{}'", tc.name),
                };
                texts.push((text, attempted));
                continue;
            };
            if !self.registry.is_active(&tc.name) {
                self.registry.activate(std::slice::from_ref(&tc.name));
            }
            self.notify(UiEvent::ToolStart {
                name: &tc.name,
                args: &tc.arguments,
            });
            texts.push((self.finish_tool(turn, tc, out, None, halt), true));
        }
        texts
    }

    /// Checks that come before running a call: argument parse errors and the
    /// loop guard. `Err` carries the text that goes back to the model instead.
    fn pre_tool(
        &mut self,
        turn: u32,
        tc: &ToolCall,
        halt: &mut Option<(Status, String)>,
    ) -> Result<(), String> {
        if let Some(err) = &tc.parse_error {
            let out = ToolOutput::err(
                ErrorClass::InvalidArgs,
                format!("error: {err}. Send the arguments as a JSON object."),
            );
            self.events.emit("tool_result", json!({"turn": turn, "call_id": tc.id, "tool": tc.name, "ok": false, "error_class": "invalid_args"}));
            self.guard
                .record(&tc.name, &json!({"__raw": tc.raw_arguments}), &out);
            return Err(out.text);
        }
        let pre = self.guard.pre_check(&tc.name, &tc.arguments);
        if matches!(pre.action, Action::Block | Action::Stop) {
            self.events.emit("loop_guard", json!({"turn": turn, "phase": "pre", "action": format!("{:?}", pre.action).to_lowercase(), "tool": tc.name, "reason": pre.reason}));
            if pre.action == Action::Stop {
                *halt = Some((Status::LoopDetected, pre.reason.clone()));
            }
            let notice = pre.notice();
            self.notify(UiEvent::Notice(&notice));
            return Err(notice);
        }
        Ok(())
    }

    /// Execute one tool call and return the text that goes back to the model.
    fn run_tool_call(
        &mut self,
        turn: u32,
        tc: &ToolCall,
        halt: &mut Option<(Status, String)>,
    ) -> String {
        if let Err(text) = self.pre_tool(turn, tc, halt) {
            return text;
        }

        self.events.emit(
            "tool_start",
            json!({"turn": turn, "call_id": tc.id, "tool": tc.name, "args": tc.arguments}),
        );
        self.notify(UiEvent::ToolStart {
            name: &tc.name,
            args: &tc.arguments,
        });
        // In plan mode reject guesses before checkpoint, syntax or job handling.
        if self.planning && !self.registry.is_active(&tc.name) && tc.name != "read_obs" {
            return self.finish_tool(
                turn,
                tc,
                ToolOutput::err(
                    ErrorClass::PermissionDenied,
                    "unavailable in read-only plan mode",
                ),
                None,
                halt,
            );
        }
        let starts_job = tc.name == "exec" && is_background(&tc.arguments);
        if tc.name == "exec" {
            self.note_background_changes();
        }
        // Fingerprint the workspace around commands that might change files, so
        // verification can tell a real change from a read-only script run.
        // External tools that run on this machine (MCP stdio or loopback servers)
        // can change files too.
        let requested = if !self.registry.deferred.is_empty()
            && (tc.name == LOAD_TOOLS || tc.name.starts_with("mcp__"))
        {
            self.registry
                .deferred
                .iter()
                .filter(|s| s.requested(&tc.name, &tc.arguments))
                .map(|s| s.cfg.clone())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let local_external = self.registry.external_may_change(&tc.name) == Some(true)
            || requested.iter().any(McpServerConfig::is_local);
        let fp_before = match (
            tc.name.as_str(),
            tc.arguments.get("cmd").and_then(Value::as_str),
        ) {
            ("exec", Some(_)) if starts_job => verify::workspace_fingerprint(&self.ws),
            ("exec", Some(cmd)) if self.verify.exec_may_change(cmd) => {
                verify::workspace_fingerprint(&self.ws)
            }
            _ if local_external => verify::workspace_fingerprint(&self.ws),
            _ => None,
        };
        // Save the original of a file before Whim's own tools first change it,
        // so the task can be undone. If it cannot be saved, the change is refused.
        let write_target = match (
            tc.name.as_str(),
            tc.arguments.get("path").and_then(Value::as_str),
        ) {
            ("edit" | "write", Some(p)) => self.ws.resolve(p).ok(),
            _ => None,
        };
        // Only a front end shows diffs, so only then is the old text read.
        let shown = write_target.clone().filter(|_| self.observer.is_some());
        let existed = shown.as_ref().is_some_and(|real| real.exists());
        let old_text = shown
            .as_ref()
            .and_then(|real| fileio::display_text(&self.ws, real, MAX_DIFF_BYTES));
        let unchanged = write_target
            .as_ref()
            .filter(|_| self.config.syntax_check)
            .and_then(|real| self.syntax.before(&self.ws, real));
        let checkpoint_err = write_target
            .as_ref()
            .and_then(|real| self.checkpoints.before_write(&self.ws, real).err());
        let discovering = !requested.is_empty();
        let failed = if discovering {
            self.discover_mcp(requested)
        } else {
            Vec::new()
        };
        let limits = self.tool_limits();
        let env = ToolEnv {
            ws: &self.ws,
            limits: &limits,
            obs: &self.obs,
            jobs: &self.jobs,
            cancel: Some(&self.cancel),
        };
        let mut out = match checkpoint_err {
            Some(e) => ToolOutput::err(ErrorClass::Io, format!("error: {e}; file not changed")),
            None if discovering && self.cancel.load(Ordering::SeqCst) => {
                ToolOutput::err(ErrorClass::Interrupted, "interrupted during MCP discovery")
            }
            None => self
                .registry
                .execute(&env, &mut self.permissions, &tc.name, &tc.arguments),
        };
        if !failed.is_empty() && out.error_class != ErrorClass::Interrupted {
            out = ToolOutput::err(
                ErrorClass::ServerError,
                format!(
                    "{}; failed to connect to MCP server(s): {}",
                    out.text,
                    failed.join(", ")
                ),
            );
        }
        if let Some(real) = &write_target {
            if out.mutated {
                self.checkpoints.after_write(&self.ws, real);
            } else {
                self.checkpoints.cancel_write(real, &self.ws);
            }
        }
        if let Some(real) = shown.filter(|_| out.mutated) {
            let changed = fileio::display_text(&self.ws, &real, MAX_DIFF_BYTES)
                .filter(|_| old_text.is_some() || !existed)
                .map(|new| diff(old_text.as_deref().unwrap_or(""), &new));
            let path = self.ws.rel(&real);
            self.notify(UiEvent::FileChanged {
                path: &path,
                created: !existed,
                diff: changed.as_ref(),
            });
        }
        if let (Some(real), Some(before), true) = (&write_target, &unchanged, out.mutated)
            && let Some(note) = self
                .syntax
                .after(&self.ws, real, before, Some(&self.cancel))
        {
            let note = self.redactor.text(&note);
            self.events.emit(
                "syntax_check",
                json!({"turn": turn, "path": self.ws.rel(real), "note": note}),
            );
            self.notify(UiEvent::Notice(note.trim_start_matches("[whim] ")));
            out.text.push('\n');
            out.text.push_str(&note);
        }
        if tc.name == "exec" && out.mutated {
            self.checkpoints.note_command(&self.ws);
        }
        let mut fs_changed =
            fp_before.and_then(|b| verify::workspace_fingerprint(&self.ws).map(|a| a != b));
        if local_external
            && fs_changed.is_none()
            && (discovering || out.error_class != ErrorClass::PermissionDenied)
        {
            // The tree was too large to fingerprint: assume the call may have changed it.
            fs_changed = Some(true);
        }
        if starts_job && out.mutated {
            match fp_before {
                // Compared with the state before it started from here on.
                Some(fp) => self.background = Some(Snapshot::Known(fp)),
                // Too large to compare: assume it changes files.
                None => {
                    self.verify.background_change();
                    self.background = Some(Snapshot::TooLarge);
                }
            }
            self.note_background_changes();
        }
        let mut moved = false;
        if let Some(before @ Snapshot::Known(_)) = self.background
            && !starts_job
            && (out.mutated || local_external)
        {
            let now = Snapshot::take(&self.ws);
            moved = now != before;
            self.background = Some(now);
        }
        let changes = self.verify.changes();
        let text = self.finish_tool(turn, tc, out, fs_changed, halt);
        // Files changed during a call that doesn't account for it, such as a
        // test run: the tests may not have seen the final files.
        if moved && self.verify.changes() == changes {
            self.verify.background_change();
        }
        text
    }

    /// Tool limits, with `read` pages sized to about an eighth of the context
    /// budget (at roughly 4 bytes per token).
    fn tool_limits(&self) -> Limits {
        let mut limits = self.config.limits.clone();
        let page = (self.config.budget.max_tokens / 2).clamp(MIN_READ_PAGE, MAX_READ_PAGE);
        limits.max_read_output_bytes = limits.max_read_output_bytes.min(page);
        limits
    }

    /// `read` already returns a bounded page that says how to get the next one.
    /// Cutting a hole in it makes the model fetch the same lines again, so pages
    /// stay whole until one turn has read about a quarter of the context budget.
    fn keep_read_whole(&mut self, tool: &str, text: &str) -> bool {
        if tool != "read" || self.inline_read_bytes + text.len() > self.config.budget.max_tokens {
            return false;
        }
        self.inline_read_bytes += text.len();
        true
    }

    /// Everything after a tool ran: redaction, verification, UI, spilling, loop
    /// guard and logging. Returns the text that goes back to the model.
    fn finish_tool(
        &mut self,
        turn: u32,
        tc: &ToolCall,
        mut out: ToolOutput,
        fs_changed: Option<bool>,
        halt: &mut Option<(Status, String)>,
    ) -> String {
        out.text = self.redactor.text(&out.text);
        self.verify
            .record(&tc.name, &tc.arguments, &out, fs_changed);
        self.notify(UiEvent::ToolEnd {
            name: &tc.name,
            output: &out,
        });

        let (mut ctx_text, obs_id) = if self.keep_read_whole(&tc.name, &out.text) {
            (out.text.clone(), None)
        } else {
            self.obs.maybe_spill(&out.text)
        };
        // Once the run is stopping, later results in a parallel batch are still
        // returned (the calls did run) but no longer count toward the loop guard.
        if halt.is_none() {
            let post = self.guard.record(&tc.name, &tc.arguments, &out);
            if matches!(post.action, Action::Nudge | Action::Stop) {
                ctx_text.push('\n');
                ctx_text.push_str(&post.notice());
                self.events.emit("loop_guard", json!({"turn": turn, "phase": "post", "action": format!("{:?}", post.action).to_lowercase(), "tool": tc.name, "reason": post.reason}));
                if post.action == Action::Stop {
                    *halt = Some((Status::LoopDetected, post.reason.clone()));
                }
            }
        }
        if out.error_class == ErrorClass::Interrupted {
            *halt = Some((Status::Interrupted, "interrupted".into()));
        }
        self.events.emit(
            "tool_result",
            json!({
                "turn": turn, "call_id": tc.id, "tool": tc.name, "ok": out.ok,
                "error_class": out.error_class.as_str(), "exit_code": out.exit_code,
                "obs_id": obs_id, "bytes": out.text.len(),
            }),
        );
        ctx_text
    }
}

/// Branch the conversation without inheriting the ability to undo the
/// parent's edits. Copy observation files before publishing the transcript.
pub fn fork_session(ws: &Workspace, source: &str) -> io::Result<String> {
    if !valid_session_id(source) {
        return Err(io::Error::other("invalid session id"));
    }
    let sessions = prepare_whim_dir(ws)?.join("sessions");
    let parent = sessions.join(source);
    for dir in [&sessions, &parent] {
        if fs::canonicalize(dir)? != *dir {
            return Err(io::Error::other("unexpected session symlink"));
        }
    }
    let (file, _) = ws
        .open_file(&parent.join("transcript.json"))
        .map_err(io::Error::other)?;
    let mut t: Transcript = serde_json::from_reader(io::BufReader::new(file))?;
    if t.session_id != source {
        return Err(io::Error::other("session id mismatch"));
    }
    let id = new_session_id();
    let dest = sessions.join(&id);
    fs::create_dir(&dest)?;
    let obs = parent.join("obs");
    if obs.try_exists()? {
        if fs::canonicalize(&obs)? != obs {
            return Err(io::Error::other("unexpected observation symlink"));
        }
        fs::create_dir(dest.join("obs"))?;
        for entry in fs::read_dir(obs)? {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|s| s.strip_suffix(".txt"))
                .is_some_and(crate::context::valid_obs_id)
                && entry.file_type()?.is_file()
            {
                fs::copy(entry.path(), dest.join("obs").join(name))?;
            }
        }
    }
    if t.messages.iter().any(|m| !m.images.is_empty()) {
        let (from, to) = (parent.join("images"), dest.join("images"));
        for image in t.messages.iter_mut().flat_map(|m| &mut m.images) {
            // One that can't be read is reported when the copy is resumed.
            if image.restore(ws, &from) {
                image.save(ws, &to).map_err(io::Error::other)?;
            }
        }
    }
    t.session_id = id.clone();
    t.pending_note = Some(format!(
        "{}\n[whim] Forked from {source}. The workspace is shared. Re-read files before editing.",
        t.pending_note.unwrap_or_default()
    ));
    let mut log = EventLog::new(
        id.clone(),
        Some(dest.join("events.jsonl")),
        Redactor::default(),
    )?;
    log.emit("fork", json!({"parent":source}));
    fileio::atomic_write(ws, &dest.join("transcript.json"), &serde_json::to_vec(&t)?)
        .map_err(io::Error::other)?;
    Ok(id)
}

/// Insert "unknown result" tool messages for any tool call without a result,
/// so the transcript is valid for the provider and nothing is blindly re-run.
pub fn reconcile(messages: Vec<Message>) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::with_capacity(messages.len());
    let mut pending: Vec<String> = Vec::new();
    let flush = |out: &mut Vec<Message>, pending: &mut Vec<String>| {
        for id in pending.drain(..) {
            out.push(Message::tool(id, UNKNOWN_RESULT));
        }
    };
    for m in messages {
        match m.role {
            Role::Tool => {
                let id = m.tool_call_id.clone().unwrap_or_default();
                if let Some(pos) = pending.iter().position(|p| *p == id) {
                    pending.remove(pos);
                    out.push(m);
                }
                // Orphan tool messages (no matching call) are dropped.
            }
            _ => {
                flush(&mut out, &mut pending);
                if m.role == Role::Assistant {
                    pending = m.tool_calls.iter().map(|c| c.id.clone()).collect();
                }
                out.push(m);
            }
        }
    }
    flush(&mut out, &mut pending);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reconcile_fills_missing_results_and_drops_orphans() {
        let call = |id: &str| ToolCall::new(id, "exec", json!({"cmd": "x"})).to_msg();
        let msgs = vec![
            Message::system("s"),
            Message::user("u"),
            Message::assistant(None, vec![call("a"), call("b")]),
            Message::tool("a", "ok"),
            Message::tool("zzz", "orphan"),
        ];
        let out = reconcile(msgs);
        assert_eq!(out.len(), 5);
        assert_eq!(out[3].tool_call_id.as_deref(), Some("a"));
        assert_eq!(out[4].tool_call_id.as_deref(), Some("b"));
        assert!(
            out[4]
                .content
                .as_deref()
                .unwrap()
                .contains("result unknown")
        );
    }

    /// Proves that a batch really runs concurrently: each handler waits (bounded)
    /// until every call in the batch has started. Run one at a time, the first
    /// call would time out and report "alone".
    #[test]
    fn read_only_batch_runs_handlers_concurrently() {
        use crate::tools::{ToolEnv, ToolSpec};
        use std::sync::atomic::AtomicUsize;
        use std::time::Duration;

        static STARTED: AtomicUsize = AtomicUsize::new(0);
        fn rendezvous(_: &ToolEnv<'_>, _: &serde_json::Map<String, Value>) -> ToolOutput {
            STARTED.fetch_add(1, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(10);
            while STARTED.load(Ordering::SeqCst) < 3 {
                if Instant::now() > deadline {
                    return ToolOutput::ok("alone");
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            ToolOutput::ok("together")
        }

        let dir = tempfile::tempdir().unwrap();
        let p = crate::provider::ScriptedProvider::new(vec![
            crate::provider::tool_response(vec![
                ToolCall::new("a", "read", json!({"n": 1})),
                ToolCall::new("b", "read", json!({"n": 2})),
                ToolCall::new("c", "read", json!({"n": 3})),
            ]),
            crate::provider::text_response("done"),
        ]);
        let mut agent = Agent::new(
            dir.path(),
            Box::new(p),
            AgentConfig {
                persist: false,
                ..Default::default()
            },
            PermissionPolicy::default(),
            Redactor::default(),
        )
        .unwrap();
        agent.registry = ToolRegistry::new(vec![ToolSpec {
            name: "read",
            description: "test",
            parameters: json!({"type": "object"}),
            capability: None,
            core: true,
            handler: rendezvous,
        }]);
        let r = agent.run("x");
        assert_eq!(r.status, Status::Completed);
        let texts: Vec<_> = agent
            .messages()
            .iter()
            .filter(|m| m.role == Role::Tool)
            .map(|m| m.content.clone().unwrap())
            .collect();
        assert_eq!(texts, ["together", "together", "together"]);
    }

    #[test]
    fn recognizes_malformed_tool_call_errors() {
        let http = |status, d: &str| ProviderError::Http {
            status,
            detail: d.into(),
        };
        assert!(is_malformed_tool_call(&http(
            500,
            r#"{"error":{"code":500,"message":"Failed to parse tool call arguments as JSON: parse error"}}"#
        )));
        assert!(!is_malformed_tool_call(&http(500, "internal server error")));
        assert!(!is_malformed_tool_call(&http(401, "invalid api key")));
        assert!(!is_malformed_tool_call(&ProviderError::Connection(
            "tool call parse".into()
        )));
    }

    #[test]
    fn session_ids_are_path_safe() {
        assert!(valid_session_id("20261219-180000-abc123"));
        for bad in ["", "../x", "a/b", "a\\b", ".", "..", "x y"] {
            assert!(!valid_session_id(bad), "{bad}");
        }
    }
}
