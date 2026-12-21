//! The agent coordinator: compact prompt, permission-checked tools, loop guard,
//! observation spilling, event log, interruption and session recovery.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::answer_format;
use crate::context::{ContextBudget, ObservationStore};
use crate::events::{EventLog, new_session_id};
use crate::fileio;
use crate::loop_guard::{Action, LoopGuard};
use crate::message::{Message, Role, ToolCall};
use crate::permissions::PermissionPolicy;
use crate::provider::{Provider, ProviderError};
use crate::redact::Redactor;
use crate::text;
use crate::tools::{ErrorClass, Limits, ToolEnv, ToolOutput, ToolRegistry, default_registry};
use crate::verify::{self, Verification, VerificationTracker};
use crate::workspace::Workspace;

pub const SYSTEM_PROMPT: &str = "You are Whim, a local coding agent. \
Use tools to inspect, edit, and verify in the workspace before answering. \
Prefer exact minimal edits and check results. Be concise. \
If the task asks for only a value or a specific format, your final reply must be exactly that, with no explanation.";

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
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    /// The model hit its output token limit before finishing its answer.
    Truncated,
    TurnLimit,
    LoopDetected,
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
}

/// Progress notifications for interactive front ends.
pub enum UiEvent<'a> {
    Text(&'a str),
    ToolStart {
        name: &'a str,
        args: &'a Value,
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
}

/// Session IDs become directory names, so only a conservative alphabet is allowed.
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub struct Agent {
    ws: Workspace,
    provider: Box<dyn Provider>,
    pub config: AgentConfig,
    registry: ToolRegistry,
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
}

fn prepare_whim_dir(ws: &Workspace) -> io::Result<PathBuf> {
    let dir = ws.root().join(".whim");
    fs::create_dir_all(dir.join("sessions"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    // Keep session data (prompts, tool output) out of version control.
    let gi = dir.join(".gitignore");
    if !gi.exists() {
        let _ = fs::write(gi, "*\n");
    }
    let real = fs::canonicalize(&dir)?;
    if !ws.contains(&real) {
        return Err(io::Error::other(".whim escapes the workspace"));
    }
    Ok(dir)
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
        let mut agent = Self {
            ws,
            provider,
            registry: default_registry(),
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

    pub fn active_tools(&self) -> Vec<&'static str> {
        self.registry.names(true)
    }

    /// Forget the conversation (keeps the session's log and permissions).
    pub fn reset(&mut self) {
        self.messages.truncate(1);
        self.guard = LoopGuard::default();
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
        // Always use the current system prompt (it may have changed between versions).
        msgs[0] = Message::system(self.config.system_prompt.clone());
        self.messages = msgs;
        self.registry.activate(&t.active_tools);
        self.events
            .emit("session_resume", json!({"messages": self.messages.len()}));
        Ok(())
    }

    fn persist_transcript(&self) {
        let Some(dir) = &self.session_dir else { return };
        let messages: Vec<Message> = self
            .messages
            .iter()
            .map(|m| Message {
                content: m.content.as_deref().map(|c| self.redactor.text(c)),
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
        };
        if let Ok(data) = serde_json::to_vec(&t) {
            let _ = fileio::atomic_write(&self.ws, &dir.join("transcript.json"), &data);
        }
    }

    /// Run one user task to completion (or a stop condition). Can be called
    /// repeatedly; the conversation continues across calls.
    pub fn run(&mut self, task: &str) -> AgentResult {
        let t0 = Instant::now();
        self.cancel.store(false, Ordering::SeqCst);
        self.verify.reset();
        self.messages.push(Message::user(task));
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
        };
        let guard_start = self.guard.interventions;

        'turns: for turn in 1..=self.config.max_turns {
            r.turns = turn;
            if self.cancel.load(Ordering::SeqCst) {
                r.status = Status::Interrupted;
                r.stop_reason = "interrupted".into();
                break;
            }
            let schemas = self.registry.active_schemas();
            let compacted = self
                .config
                .budget
                .compact(&mut self.messages, &schemas, &mut self.obs);
            if compacted > 0 {
                r.compactions += compacted as u32;
                self.events
                    .emit("compaction", json!({"turn": turn, "count": compacted}));
            }
            let tool_names: Vec<&str> = schemas
                .iter()
                .filter_map(|s| s["function"]["name"].as_str())
                .collect();
            self.events.emit(
                "turn_start",
                json!({"turn": turn, "active_tools": tool_names}),
            );

            let observer = &mut self.observer;
            let mut on_text = |t: &str| {
                if let Some(o) = observer.as_mut() {
                    o(UiEvent::Text(t));
                }
            };
            let resp = match self.provider.complete(
                &self.messages,
                &schemas,
                &mut on_text,
                Some(&self.cancel),
            ) {
                Ok(resp) => resp,
                Err(ProviderError::Interrupted) => {
                    r.status = Status::Interrupted;
                    r.stop_reason = "interrupted".into();
                    break;
                }
                Err(e) => {
                    r.status = Status::ProviderError;
                    r.stop_reason = e.to_string();
                    r.final_answer = format!("Provider error: {e}");
                    self.events
                        .emit("error", json!({"turn": turn, "error": e.to_string()}));
                    break;
                }
            };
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
                self.messages.push(Message::assistant(stored, vec![]));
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

            self.messages.push(Message::assistant(
                content,
                resp.tool_calls.iter().map(ToolCall::to_msg).collect(),
            ));
            // Persist before running tools so a crash mid-tool is detectable on resume.
            self.persist_transcript();

            let mut halt: Option<(Status, String)> = None;
            for (i, tc) in resp.tool_calls.iter().enumerate() {
                if let Some((_, reason)) = &halt {
                    let note = format!("[whim] skipped: run stopped ({reason})");
                    self.messages.push(Message::tool(tc.id.clone(), note));
                    continue;
                }
                if self.cancel.load(Ordering::SeqCst) {
                    for rest in &resp.tool_calls[i..] {
                        self.messages.push(Message::tool(
                            rest.id.clone(),
                            "[whim] interrupted by the user before this call ran",
                        ));
                    }
                    halt = Some((Status::Interrupted, "interrupted".into()));
                    break;
                }
                r.tool_calls += 1;
                let text = self.run_tool_call(turn, tc, &mut halt);
                self.messages.push(Message::tool(tc.id.clone(), text));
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

        r.guard_interventions = self.guard.interventions - guard_start;
        r.wall_ms = t0.elapsed().as_millis() as u64;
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
        let mut on_text = |t: &str| {
            if let Some(o) = observer.as_mut() {
                o(UiEvent::Text(t));
            }
        };
        let outcome =
            self.provider
                .complete(&self.messages, &schemas, &mut on_text, Some(&self.cancel));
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

    /// Execute one tool call and return the text that goes back to the model.
    fn run_tool_call(
        &mut self,
        turn: u32,
        tc: &ToolCall,
        halt: &mut Option<(Status, String)>,
    ) -> String {
        if let Some(err) = &tc.parse_error {
            let out = ToolOutput::err(
                ErrorClass::InvalidArgs,
                format!("error: {err}. Send the arguments as a JSON object."),
            );
            self.events.emit("tool_result", json!({"turn": turn, "call_id": tc.id, "tool": tc.name, "ok": false, "error_class": "invalid_args"}));
            self.guard
                .record(&tc.name, &json!({"__raw": tc.raw_arguments}), &out);
            return out.text;
        }
        let pre = self.guard.pre_check(&tc.name, &tc.arguments);
        if matches!(pre.action, Action::Block | Action::Stop) {
            self.events.emit("loop_guard", json!({"turn": turn, "phase": "pre", "action": format!("{:?}", pre.action).to_lowercase(), "tool": tc.name, "reason": pre.reason}));
            if pre.action == Action::Stop {
                *halt = Some((Status::LoopDetected, pre.reason.clone()));
            }
            let notice = pre.notice();
            self.notify(UiEvent::Notice(&notice));
            return notice;
        }

        self.events.emit(
            "tool_start",
            json!({"turn": turn, "call_id": tc.id, "tool": tc.name, "args": tc.arguments}),
        );
        self.notify(UiEvent::ToolStart {
            name: &tc.name,
            args: &tc.arguments,
        });
        let env = ToolEnv {
            ws: &self.ws,
            limits: &self.config.limits,
            obs: &self.obs,
            cancel: Some(&self.cancel),
        };
        // Fingerprint the workspace around commands that might change files, so
        // verification can tell a real change from a read-only script run.
        let fp_before = match (
            tc.name.as_str(),
            tc.arguments.get("cmd").and_then(Value::as_str),
        ) {
            ("exec", Some(cmd)) if self.verify.exec_may_change(cmd) => {
                verify::workspace_fingerprint(&self.ws)
            }
            _ => None,
        };
        let mut out = self
            .registry
            .execute(&env, &mut self.permissions, &tc.name, &tc.arguments);
        let fs_changed =
            fp_before.and_then(|b| verify::workspace_fingerprint(&self.ws).map(|a| a != b));
        out.text = self.redactor.text(&out.text);
        self.verify
            .record(&tc.name, &tc.arguments, &out, fs_changed);
        self.notify(UiEvent::ToolEnd {
            name: &tc.name,
            output: &out,
        });

        let (mut ctx_text, obs_id) = self.obs.maybe_spill(&out.text);
        if obs_id.is_some() && !self.registry.is_active("read_obs") {
            // Make the retrieval tool visible from the next request onward.
            self.registry.activate(&["read_obs".to_string()]);
        }
        let post = self.guard.record(&tc.name, &tc.arguments, &out);
        if matches!(post.action, Action::Nudge | Action::Stop) {
            ctx_text.push('\n');
            ctx_text.push_str(&post.notice());
            self.events.emit("loop_guard", json!({"turn": turn, "phase": "post", "action": format!("{:?}", post.action).to_lowercase(), "tool": tc.name, "reason": post.reason}));
            if post.action == Action::Stop {
                *halt = Some((Status::LoopDetected, post.reason.clone()));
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

    #[test]
    fn session_ids_are_path_safe() {
        assert!(valid_session_id("20261219-180000-abc123"));
        for bad in ["", "../x", "a/b", "a\\b", ".", "..", "x y"] {
            assert!(!valid_session_id(bad), "{bad}");
        }
    }
}
