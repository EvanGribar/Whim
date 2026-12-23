//! Compact tool plane: specs, permission-checked dispatch and handlers.

use std::borrow::Cow;
use std::fs;
use std::io::{BufReader, Cursor, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::context::{ObservationStore, valid_obs_id};
use crate::fileio::{self, BoundedLines, Encoding, Newline, TextBody};
use crate::jobs::{JobInfo, JobOutput, JobState, JobStore};
use crate::mcp::DeferredServer;
use crate::permissions::{Capability, PermissionPolicy};
use crate::process;
use crate::text;
use crate::walk::{self, WalkStats};
use crate::workspace::{IGNORED_DIRS, PathError, Workspace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ErrorClass {
    #[default]
    None,
    InvalidArgs,
    PathBoundary,
    NotFound,
    IsDir,
    NotRegular,
    Binary,
    TooLarge,
    EditMiss,
    EditAmbiguous,
    ExecFail,
    ExecTimeout,
    PermissionDenied,
    Interrupted,
    ToolUnknown,
    EmptySearch,
    Io,
    Internal,
    /// An external tool ran and reported failure (MCP `isError`).
    ToolError,
    /// An external tool server could not be reached or broke the protocol.
    ServerError,
}

impl ErrorClass {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorClass::None => "",
            ErrorClass::InvalidArgs => "invalid_args",
            ErrorClass::PathBoundary => "path_boundary",
            ErrorClass::NotFound => "not_found",
            ErrorClass::IsDir => "is_dir",
            ErrorClass::NotRegular => "not_regular",
            ErrorClass::Binary => "binary",
            ErrorClass::TooLarge => "too_large",
            ErrorClass::EditMiss => "edit_miss",
            ErrorClass::EditAmbiguous => "edit_ambiguous",
            ErrorClass::ExecFail => "exec_fail",
            ErrorClass::ExecTimeout => "exec_timeout",
            ErrorClass::PermissionDenied => "permission_denied",
            ErrorClass::Interrupted => "interrupted",
            ErrorClass::ToolUnknown => "tool_unknown",
            ErrorClass::EmptySearch => "empty_search",
            ErrorClass::Io => "io_error",
            ErrorClass::Internal => "internal_error",
            ErrorClass::ToolError => "tool_error",
            ErrorClass::ServerError => "server_error",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    pub ok: bool,
    pub text: String,
    pub error_class: ErrorClass,
    pub exit_code: Option<i32>,
    /// True when the tool changed workspace state (used by the loop guard).
    pub mutated: bool,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            ok: true,
            text: text.into(),
            error_class: ErrorClass::None,
            exit_code: None,
            mutated: false,
        }
    }
    pub fn err(class: ErrorClass, text: impl Into<String>) -> Self {
        Self {
            ok: false,
            text: text.into(),
            error_class: class,
            exit_code: None,
            mutated: false,
        }
    }
    /// Successful but empty result (e.g. a search with no hits).
    pub fn empty(class: ErrorClass, text: impl Into<String>) -> Self {
        Self {
            ok: true,
            text: text.into(),
            error_class: class,
            exit_code: None,
            mutated: false,
        }
    }
    fn mutated(mut self) -> Self {
        self.mutated = true;
        self
    }
}

fn path_err(e: PathError) -> ToolOutput {
    let class = match e {
        PathError::Escape(_) => ErrorClass::PathBoundary,
        PathError::Invalid(_) => ErrorClass::InvalidArgs,
        PathError::NotRegular(_) => ErrorClass::NotRegular,
        PathError::Io(_) => ErrorClass::Io,
    };
    ToolOutput::err(class, format!("error: {e}"))
}

/// Resource limits applied by tool handlers.
#[derive(Debug, Clone)]
pub struct Limits {
    pub exec_timeout: Duration,
    pub max_exec_timeout: Duration,
    pub max_exec_output_bytes: usize,
    /// Largest file `edit`/`write` will load or produce.
    pub max_edit_bytes: u64,
    /// Default number of lines `read` returns.
    pub read_lines: usize,
    /// Largest page `read` returns; it ends at a line boundary. The agent lowers
    /// this to fit its context budget.
    pub max_read_output_bytes: usize,
    pub max_line_chars: usize,
    /// Files larger than this are counted but their total line count is not computed.
    pub max_line_count_bytes: u64,
    pub max_search_file_bytes: u64,
    pub search_deadline: Duration,
    pub max_search_hits: usize,
    pub max_walk_files: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            exec_timeout: Duration::from_secs(30),
            max_exec_timeout: Duration::from_secs(300),
            max_exec_output_bytes: 32 * 1024,
            max_edit_bytes: 8 * 1024 * 1024,
            read_lines: 200,
            max_read_output_bytes: 64 * 1024,
            max_line_chars: 2000,
            max_line_count_bytes: 32 * 1024 * 1024,
            max_search_file_bytes: 4 * 1024 * 1024,
            search_deadline: Duration::from_secs(10),
            max_search_hits: 80,
            max_walk_files: 200_000,
        }
    }
}

/// Everything a handler may touch.
pub struct ToolEnv<'a> {
    pub ws: &'a Workspace,
    pub limits: &'a Limits,
    pub obs: &'a ObservationStore,
    pub jobs: &'a JobStore,
    pub cancel: Option<&'a AtomicBool>,
}

type Handler = fn(&ToolEnv<'_>, &Map<String, Value>) -> ToolOutput;

/// A built-in tool, described statically.
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
    pub capability: Option<Capability>,
    /// Core tools are exposed from the first request; others via `load_tools`.
    pub core: bool,
    pub(crate) handler: Handler,
}

impl ToolSpec {
    pub fn schema(&self) -> Value {
        json!({"type": "function", "function": {"name": self.name, "description": self.description, "parameters": self.parameters}})
    }
}

/// A tool provided at run time from outside Whim (e.g. an MCP server).
pub trait ExternalTool: Send + Sync {
    fn call(&self, env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput;
    /// Whether a call might change files in the workspace (a local process
    /// can; a remote service cannot). Used to decide when verification must
    /// fingerprint the workspace around the call.
    fn may_change_workspace(&self) -> bool;
}

/// Registration data for an [`ExternalTool`].
pub struct ExternalSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub capability: Capability,
    pub core: bool,
    pub tool: Arc<dyn ExternalTool>,
}

enum Kind {
    Builtin(Handler),
    External(Arc<dyn ExternalTool>),
}

struct Entry {
    name: Cow<'static, str>,
    description: Cow<'static, str>,
    parameters: Value,
    capability: Option<Capability>,
    kind: Kind,
}

impl Entry {
    fn schema(&self) -> Value {
        json!({"type": "function", "function": {"name": self.name, "description": self.description, "parameters": self.parameters}})
    }
}

pub struct ToolRegistry {
    entries: Vec<Entry>,
    active: Vec<bool>,
    pub(crate) deferred: Vec<DeferredServer>,
}

pub const LOAD_TOOLS: &str = "load_tools";

/// Tools that only read workspace or session state, so independent calls can run
/// concurrently. This is an explicit allow-list: a tool added later (including one
/// from an external source) runs sequentially until it is reviewed and listed here.
/// Tools with a permission capability are never parallel-safe, even if listed.
pub const PARALLEL_SAFE: &[&str] = &["read", "find", "read_obs"];

impl ToolRegistry {
    pub(crate) fn planning() -> Self {
        let mut registry = default_registry();
        registry
            .entries
            .retain(|e| PARALLEL_SAFE.contains(&e.name.as_ref()) || e.name == LOAD_TOOLS);
        registry.active = registry
            .entries
            .iter()
            .map(|e| e.name != "read_obs")
            .collect();
        registry
    }

    pub fn new(specs: Vec<ToolSpec>) -> Self {
        let active = specs.iter().map(|s| s.core).collect();
        let entries = specs
            .into_iter()
            .map(|s| Entry {
                name: Cow::Borrowed(s.name),
                description: Cow::Borrowed(s.description),
                parameters: s.parameters,
                capability: s.capability,
                kind: Kind::Builtin(s.handler),
            })
            .collect();
        Self {
            entries,
            active,
            deferred: Vec::new(),
        }
    }

    /// Register external tools. A name that is already taken is skipped and
    /// returned, so a server can never shadow a built-in tool.
    pub fn add_external(&mut self, specs: Vec<ExternalSpec>) -> Vec<String> {
        let mut rejected = Vec::new();
        for s in specs {
            if self.position(&s.name).is_some() {
                rejected.push(s.name);
                continue;
            }
            self.active.push(s.core);
            self.entries.push(Entry {
                name: Cow::Owned(s.name),
                description: Cow::Owned(s.description),
                parameters: s.parameters,
                capability: Some(s.capability),
                kind: Kind::External(s.tool),
            });
        }
        rejected
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.name == name)
    }

    pub fn names(&self, active: bool) -> Vec<&str> {
        let mut names: Vec<_> = self
            .entries
            .iter()
            .zip(&self.active)
            .filter(|(_, a)| **a == active)
            .map(|(e, _)| e.name.as_ref())
            .collect();
        if !active {
            names.extend(self.deferred_names());
        }
        names
    }

    fn deferred_names(&self) -> impl Iterator<Item = &str> {
        self.deferred
            .iter()
            .flat_map(|s| s.names.iter().map(String::as_str))
    }

    pub fn is_active(&self, name: &str) -> bool {
        self.position(name).is_some_and(|i| self.active[i])
    }

    /// Activate tools by name. Returns (activated, unknown).
    pub fn activate(&mut self, names: &[String]) -> (Vec<String>, Vec<String>) {
        let mut done = Vec::new();
        let mut missing = Vec::new();
        for n in names {
            match self.position(n) {
                Some(i) => {
                    self.active[i] = true;
                    done.push(n.clone());
                }
                None => missing.push(n.clone()),
            }
        }
        (done, missing)
    }

    /// Schemas sent to the provider, in stable registration order. The
    /// `load_tools` description names the inactive tools so they can be found.
    pub fn active_schemas(&self) -> Vec<Value> {
        let inactive = self.names(false);
        self.entries
            .iter()
            .zip(&self.active)
            .filter(|(_, a)| **a)
            .map(|(e, _)| {
                let mut v = e.schema();
                if e.name == LOAD_TOOLS {
                    let desc = if inactive.is_empty() {
                        "Activate optional tools (none available).".to_string()
                    } else {
                        format!("Activate optional tools: {}.", inactive.join(", "))
                    };
                    v["function"]["description"] = Value::String(desc);
                }
                v
            })
            .collect()
    }

    pub fn capability(&self, name: &str) -> Option<Capability> {
        self.position(name).and_then(|i| self.entries[i].capability)
    }

    /// `Some(..)` for external tools: whether the call may change workspace files.
    pub fn external_may_change(&self, name: &str) -> Option<bool> {
        match &self.entries[self.position(name)?].kind {
            Kind::External(t) => Some(t.may_change_workspace()),
            Kind::Builtin(_) => None,
        }
    }

    /// Validate, permission-check and run a tool. Never panics: handler panics
    /// are reported as internal errors.
    pub fn execute(
        &mut self,
        env: &ToolEnv<'_>,
        perms: &mut PermissionPolicy,
        name: &str,
        args: &Value,
    ) -> ToolOutput {
        let Some(idx) = self.position(name) else {
            return ToolOutput::err(
                ErrorClass::ToolUnknown,
                format!(
                    "error: unknown tool '{name}'. Available: {}",
                    self.names(true).join(", ")
                ),
            );
        };
        let Some(obj) = args.as_object() else {
            return ToolOutput::err(
                ErrorClass::InvalidArgs,
                format!("error: arguments for '{name}' must be a JSON object"),
            );
        };
        if name == LOAD_TOOLS {
            return self.load_tools(obj);
        }
        if let Some(cap) = self.entries[idx].capability {
            // The user approves the change they are shown. If the file changes
            // while they decide, that is no longer the change that would be made.
            let target = obj.get("path").and_then(Value::as_str);
            let target = target.filter(|_| cap == Capability::Write);
            let state = || {
                let meta = fs::metadata(env.ws.resolve(target?).ok()?).ok()?;
                Some((meta.len(), meta.modified().ok()))
            };
            let before = state();
            if let Err(reason) = perms.check(cap, name, args) {
                return ToolOutput::err(
                    ErrorClass::PermissionDenied,
                    format!("error: permission denied: {reason}"),
                );
            }
            if state() != before {
                return ToolOutput::err(
                    ErrorClass::Io,
                    format!(
                        "error: {} changed while the user was asked to approve this, so nothing was written. Read it again before retrying.",
                        target.unwrap_or("the file")
                    ),
                );
            }
        }
        // A known-but-inactive tool called directly is activated for later turns.
        self.active[idx] = true;
        run_handler(&self.entries[idx], env, obj)
    }

    /// True when `name` is a registered, read-only built-in tool that needs no
    /// permission, so calls to it may run concurrently with each other.
    /// External (MCP) tools never qualify.
    pub fn is_parallel_safe(&self, name: &str) -> bool {
        PARALLEL_SAFE.contains(&name)
            && self.position(name).is_some_and(|i| {
                let e = &self.entries[i];
                e.capability.is_none() && matches!(e.kind, Kind::Builtin(_))
            })
    }

    /// Run a parallel-safe tool through a shared reference, so several calls can
    /// run at once on different threads. It does not activate the tool: call
    /// [`ToolRegistry::activate`] afterwards on the owning thread. Any tool that is
    /// not parallel-safe is refused here and must go through [`ToolRegistry::execute`].
    pub fn execute_read_only(&self, env: &ToolEnv<'_>, name: &str, args: &Value) -> ToolOutput {
        if !self.is_parallel_safe(name) {
            return ToolOutput::err(
                ErrorClass::Internal,
                format!("error: internal error: '{name}' cannot run concurrently"),
            );
        }
        let Some(obj) = args.as_object() else {
            return ToolOutput::err(
                ErrorClass::InvalidArgs,
                format!("error: arguments for '{name}' must be a JSON object"),
            );
        };
        match self.position(name) {
            Some(i) => run_handler(&self.entries[i], env, obj),
            None => ToolOutput::err(
                ErrorClass::ToolUnknown,
                format!("error: unknown tool '{name}'"),
            ),
        }
    }

    fn load_tools(&mut self, args: &Map<String, Value>) -> ToolOutput {
        let names: Option<Vec<String>> = args.get("names").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        });
        match names {
            Some(names) if !names.is_empty() => {
                let (done, missing) = self.activate(&names);
                let mut msg = format!(
                    "activated: {}",
                    if done.is_empty() {
                        "(none)".to_string()
                    } else {
                        done.join(", ")
                    }
                );
                if missing.is_empty() {
                    ToolOutput::ok(msg)
                } else {
                    msg.push_str(&format!("; unknown: {}", missing.join(", ")));
                    ToolOutput::err(ErrorClass::ToolUnknown, msg)
                }
            }
            _ => {
                let catalog: Vec<String> = self
                    .entries
                    .iter()
                    .zip(&self.active)
                    .filter(|(_, a)| !**a)
                    .map(|(e, _)| format!("{} ({})", e.name, e.description))
                    .chain(
                        self.deferred_names()
                            .map(|name| format!("{name} (on demand)")),
                    )
                    .collect();
                ToolOutput::ok(format!(
                    "optional tools: {}",
                    if catalog.is_empty() {
                        "(none)".into()
                    } else {
                        catalog.join(", ")
                    }
                ))
            }
        }
    }
}

/// Call a handler, reporting a panic as an internal error.
fn run_handler(entry: &Entry, env: &ToolEnv<'_>, obj: &Map<String, Value>) -> ToolOutput {
    let result = match &entry.kind {
        Kind::Builtin(handler) => {
            let handler = *handler;
            catch_unwind(AssertUnwindSafe(|| handler(env, obj)))
        }
        Kind::External(tool) => catch_unwind(AssertUnwindSafe(|| tool.call(env, obj))),
    };
    match result {
        Ok(out) => out,
        Err(_) => ToolOutput::err(
            ErrorClass::Internal,
            format!("error: internal error in tool '{}'", entry.name),
        ),
    }
}

// ---------- argument helpers ----------

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, ToolOutput> {
    match args.get(key) {
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(ToolOutput::err(
            ErrorClass::InvalidArgs,
            format!("error: '{key}' must be a string"),
        )),
        None => Err(ToolOutput::err(
            ErrorClass::InvalidArgs,
            format!("error: '{key}' is required"),
        )),
    }
}

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ToolOutput> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(ToolOutput::err(
            ErrorClass::InvalidArgs,
            format!("error: '{key}' must be a string"),
        )),
    }
}

/// Accepts JSON integers, integral floats and numeric strings (small models emit all three).
fn opt_int(args: &Map<String, Value>, key: &str) -> Result<Option<i64>, ToolOutput> {
    let bad = || {
        ToolOutput::err(
            ErrorClass::InvalidArgs,
            format!("error: '{key}' must be an integer"),
        )
    };
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(Some(i))
            } else {
                match n.as_f64() {
                    Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => Ok(Some(f as i64)),
                    _ => Err(bad()),
                }
            }
        }
        Some(Value::String(s)) => s.trim().parse::<i64>().map(Some).map_err(|_| bad()),
        Some(_) => Err(bad()),
    }
}

fn opt_f64(args: &Map<String, Value>, key: &str) -> Result<Option<f64>, ToolOutput> {
    let bad = || {
        ToolOutput::err(
            ErrorClass::InvalidArgs,
            format!("error: '{key}' must be a number"),
        )
    };
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_f64().map(Some).ok_or_else(bad),
        Some(Value::String(s)) => s.trim().parse::<f64>().map(Some).map_err(|_| bad()),
        Some(_) => Err(bad()),
    }
}

fn opt_bool(args: &Map<String, Value>, key: &str) -> Result<bool, ToolOutput> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => Ok(true),
        Some(Value::String(s)) if s.is_empty() || s.eq_ignore_ascii_case("false") => Ok(false),
        Some(_) => Err(ToolOutput::err(
            ErrorClass::InvalidArgs,
            format!("error: '{key}' must be true or false"),
        )),
    }
}

/// Whether these `exec` arguments ask for a background command.
pub fn is_background(args: &Value) -> bool {
    args.as_object()
        .is_some_and(|a| opt_bool(a, "background").unwrap_or(false))
}

macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(out) => return out,
        }
    };
}

// ---------- shared helpers ----------

fn list_dir_names(dir: &Path, cap: usize) -> (Vec<String>, usize) {
    let mut names = Vec::new();
    let mut total = 0;
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if IGNORED_DIRS.contains(&name.as_str()) {
                continue;
            }
            total += 1;
            if names.len() < cap {
                let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                names.push(if is_dir { format!("{name}/") } else { name });
            }
        }
    }
    names.sort();
    (names, total)
}

fn suggest_siblings(ws: &Workspace, target: &Path) -> String {
    let mut parent = target.parent();
    while let Some(p) = parent {
        if p.exists() || !ws.contains(p) {
            break;
        }
        parent = p.parent();
    }
    let Some(parent) = parent.filter(|p| ws.contains(p) && p.is_dir()) else {
        return String::new();
    };
    let (entries, _) = list_dir_names(parent, 2000);
    if entries.is_empty() {
        return String::new();
    }
    let want = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut scored: Vec<(f64, &String)> = entries
        .iter()
        .map(|e| (text::bigram_similarity(&want, e.trim_end_matches('/')), e))
        .filter(|(s, _)| *s >= 0.4)
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let rel_parent = match ws.rel(parent) {
        r if r.is_empty() => ".".to_string(),
        r => r,
    };
    let shown: Vec<&str> = entries.iter().take(15).map(String::as_str).collect();
    let mut hint = format!("in {rel_parent}: {}", shown.join(", "));
    if !scored.is_empty() {
        let close: Vec<&str> = scored.iter().take(3).map(|(_, e)| e.as_str()).collect();
        hint = format!("closest: {}; {hint}", close.join(", "));
    }
    hint
}

fn not_found(ws: &Workspace, raw: &str, target: &Path) -> ToolOutput {
    let hint = suggest_siblings(ws, target);
    let mut msg = format!("error: not found: {raw}");
    if !hint.is_empty() {
        msg.push_str(&format!(" ({hint})"));
    }
    ToolOutput::err(ErrorClass::NotFound, msg)
}

/// Open a resolved path as a regular file, distinguishing missing/dir cases.
fn open_existing(
    env: &ToolEnv<'_>,
    raw: &str,
    real: &Path,
) -> Result<(fs::File, fs::Metadata), ToolOutput> {
    match fs::metadata(real) {
        Err(_) => Err(not_found(env.ws, raw, real)),
        Ok(m) if m.is_dir() => Err(ToolOutput::err(
            ErrorClass::IsDir,
            format!("error: is a directory: {raw}"),
        )),
        Ok(_) => env.ws.open_file(real).map_err(path_err),
    }
}

/// Consume the sniffing prefix once. Callers reading the body chain it back on.
fn read_head(file: &mut fs::File, n: usize) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(n);
    file.by_ref().take(n as u64).read_to_end(&mut head)?;
    Ok(head)
}

// ---------- read ----------

/// A page of a stored output, cut at a line boundary like any other file.
fn read_stored(env: &ToolEnv<'_>, id: &str, start: Option<i64>, end: Option<i64>) -> ToolOutput {
    let first = start.unwrap_or(1).max(1) as usize;
    let last = end.map_or(first + env.limits.read_lines - 1, |e| e.max(1) as usize);
    let mut out = env.obs.read_range(id, first, last);
    let cap = env.limits.max_read_output_bytes;
    if !out.ok || out.text.len() <= cap {
        return out;
    }
    let ends: Vec<usize> = out.text.match_indices('\n').map(|(i, _)| i).collect();
    // ends[0] closes the header, so ends[n] closes the nth line shown.
    let shown = ends
        .iter()
        .filter(|&&i| i <= cap)
        .count()
        .saturating_sub(1)
        .max(1);
    if let Some(&cut) = ends.get(shown) {
        out.text.truncate(cut);
        out.text
            .push_str(&format!("\n...(more lines; pass start={})", first + shown));
    }
    out
}

fn handle_read(env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
    let raw = tri!(req_str(args, "path"));
    let start = tri!(opt_int(args, "start"));
    let end = tri!(opt_int(args, "end"));
    let real = match env.ws.resolve(raw) {
        Ok(p) => p,
        Err(e) => return path_err(e),
    };
    let rel = env.ws.rel(&real);

    // Stored outputs read like files, so getting one back needs no extra tool.
    // Adding a tool mid-task would change the start of every later prompt and
    // cost the server its whole prefix cache.
    if valid_obs_id(raw) && !real.exists() {
        return read_stored(env, raw, start, end);
    }

    if real.is_dir() {
        let (names, total) = list_dir_names(&real, 200);
        let shown = if rel.is_empty() { ".".to_string() } else { rel };
        let mut body = if names.is_empty() {
            "(empty)".to_string()
        } else {
            names.join("\n")
        };
        if total > names.len() {
            body.push_str(&format!("\n...({} more)", total - names.len()));
        }
        return ToolOutput::ok(format!("[{shown}/]\n{body}"));
    }

    let (mut file, meta) = match open_existing(env, raw, &real) {
        Ok(v) => v,
        Err(out) => return out,
    };
    let head = match read_head(&mut file, fileio::BINARY_SNIFF_BYTES) {
        Ok(h) => h,
        Err(e) => return ToolOutput::err(ErrorClass::Io, format!("error: {e}")),
    };
    if meta.len() == 0 {
        return ToolOutput::ok(format!("[{rel}: empty]"));
    }
    if fileio::looks_binary(&head) {
        return ToolOutput::err(
            ErrorClass::Binary,
            format!("error: {rel} is a binary file ({} bytes)", meta.len()),
        );
    }

    let s_idx = start.unwrap_or(1).max(1) as usize;
    let explicit_end = end.map(|e| e.max(0) as usize);
    let e_idx = explicit_end
        .unwrap_or(s_idx + env.limits.read_lines - 1)
        .max(s_idx);
    let count_all = meta.len() <= env.limits.max_line_count_bytes;

    // UTF-16 files are transcoded in memory (bounded by max_edit_bytes).
    let lines: Box<dyn Iterator<Item = std::io::Result<fileio::Line>>> =
        if Encoding::sniff(&head).is_utf16() {
            let mut input = head.as_slice().chain(file);
            let data = match fileio::read_limited(&mut input, env.limits.max_edit_bytes) {
                Ok(d) => d,
                Err(e) => return ToolOutput::err(ErrorClass::TooLarge, format!("error: {e}")),
            };
            let body = match TextBody::decode(&data) {
                Ok(b) => b.body,
                Err(e) => return ToolOutput::err(ErrorClass::Io, format!("error: {e}")),
            };
            Box::new(
                BoundedLines::new(std::io::Cursor::new(body), env.limits.max_line_chars)
                    .collect::<Vec<_>>()
                    .into_iter(),
            )
        } else {
            let mut prefix = Cursor::new(head);
            if prefix.get_ref().starts_with(Encoding::Utf8Bom.bom()) {
                prefix.set_position(3);
            }
            Box::new(BoundedLines::new(
                prefix.chain(BufReader::new(file)),
                env.limits.max_line_chars,
            ))
        };

    let mut out = String::new();
    let mut total = 0usize;
    let mut last_shown = 0usize;
    let mut capped = false;
    for line in lines {
        let line = match line {
            Ok(l) => l,
            Err(e) => return ToolOutput::err(ErrorClass::Io, format!("error: {e}")),
        };
        total += 1;
        if total >= s_idx && total <= e_idx && !capped {
            let marker = if line.truncated {
                " ...[line truncated]"
            } else {
                ""
            };
            let entry = format!("{total}: {}{marker}\n", line.text);
            // Always show at least one line, so "pass start=N" makes progress.
            if !out.is_empty() && out.len() + entry.len() > env.limits.max_read_output_bytes {
                capped = true;
            } else {
                out.push_str(&entry);
                last_shown = total;
            }
        }
        if total > e_idx && !count_all {
            break;
        }
    }
    let total_str = if count_all || total <= e_idx {
        total.to_string()
    } else {
        "?".to_string()
    };
    if total < s_idx {
        return ToolOutput::err(
            ErrorClass::InvalidArgs,
            format!("error: start={s_idx} is past the end of {rel} ({total} lines)"),
        );
    }
    let header = format!("[{rel} L{s_idx}-{last_shown}/{total_str}]");
    let mut text = format!("{header}\n{}", out.trim_end_matches('\n'));
    let more = last_shown < total || (!count_all && total > e_idx);
    if more && (capped || explicit_end.is_none()) {
        text.push_str(&format!("\n...(more lines; pass start={})", last_shown + 1));
    }
    ToolOutput::ok(text)
}

// ---------- edit ----------

fn find_all(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    memchr::memmem::find_iter(hay, needle).collect()
}

fn line_of(hay: &[u8], pos: usize) -> usize {
    memchr::memchr_iter(b'\n', &hay[..pos]).count() + 1
}

/// Locate the line window most similar to `old` for a helpful miss message.
fn best_edit_match(content: &str, old: &str) -> Option<(usize, String, f64)> {
    let lines: Vec<&str> = content.lines().collect();
    let old_lines: Vec<&str> = old.lines().map(str::trim).collect();
    if lines.is_empty() || old_lines.is_empty() {
        return None;
    }
    let window = old_lines.len();
    let old_lengths: Vec<_> = old_lines.iter().map(|s| s.chars().count()).collect();
    let max_start = lines.len().saturating_sub(window);
    let step = if max_start <= 2000 {
        1
    } else {
        max_start / 2000
    };
    let mut best = (0.0f64, 0usize);
    for i in (0..=max_start).step_by(step) {
        let candidate = &lines[i..(i + window).min(lines.len())];
        // At most the shorter line's bigrams can match. Sum in the same
        // order as the real score, including zero for missing lines.
        let upper = old_lengths
            .iter()
            .zip(candidate)
            .map(|(&a, b)| {
                let b = b.trim().chars().count();
                if a == b {
                    1.0
                } else if a < 2 || b < 2 {
                    0.0
                } else {
                    2.0 * (a.min(b) - 1) as f64 / (a + b - 2) as f64
                }
            })
            .sum::<f64>()
            / window as f64;
        if upper < 0.35 || upper <= best.0 {
            continue;
        }
        let score = old_lines
            .iter()
            .zip(candidate)
            .map(|(a, b)| text::bigram_similarity(a, b.trim()))
            .sum::<f64>()
            / window as f64;
        if score > best.0 {
            best = (score, i);
            if score == 1.0 {
                break;
            }
        }
    }
    if best.0 < 0.35 {
        return None;
    }
    let lo = best.1.saturating_sub(2);
    let hi = (best.1 + window + 2).min(lines.len());
    let snippet = (lo..hi)
        .map(|n| format!("{}: {}", n + 1, text::clip(lines[n], 300)))
        .collect::<Vec<_>>()
        .join("\n");
    Some((best.1 + 1, snippet, best.0))
}

fn edit_preview(rel: &str, line: usize, old: &str, new: &str) -> String {
    let mut out = vec![format!("@@ {rel} L{line} @@")];
    let olds: Vec<String> = old.lines().map(|l| format!("-{l}")).collect();
    let news: Vec<String> = new.lines().map(|l| format!("+{l}")).collect();
    let all: Vec<String> = olds.into_iter().chain(news).collect();
    let n = all.len();
    out.extend(all.into_iter().take(24));
    if n > 24 {
        out.push(format!("...({} more diff lines)", n - 24));
    }
    out.join("\n")
}

/// Finds `old` in `body` when every line is indented by the same extra or
/// missing whitespace, a common slip when a model copies code. Returns the
/// position and length of the only match, and `new` shifted the same way.
/// Anything less clear-cut is left to the caller as a miss.
fn reindented_match(body: &[u8], old: &str, new: &str) -> Option<(usize, usize, String)> {
    fn indent(l: &str) -> &str {
        &l[..l.len() - l.trim_start_matches([' ', '\t']).len()]
    }
    // Deleting whole lines also takes their last line ending.
    let delete_lines = new.is_empty() && old.ends_with('\n');
    let (old, new) = match old.strip_suffix('\n') {
        Some(o) => (
            o,
            if new.is_empty() {
                ""
            } else {
                new.strip_suffix('\n')?
            },
        ),
        None => (old, new),
    };
    let old_lines: Vec<&str> = old.lines().collect();
    let first = old_lines.iter().position(|l| !l.trim().is_empty())?;

    // Byte ranges of the file's lines, without their line endings.
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    for end in memchr::memchr_iter(b'\n', body).chain([body.len()]) {
        let cr = usize::from(end > start && body[end - 1] == b'\r');
        lines.push((start, end - cr));
        start = end + 1;
    }

    let mut found: Option<(usize, usize, String)> = None;
    for window in lines.windows(old_lines.len()) {
        let text = |i: usize| std::str::from_utf8(&body[window[i].0..window[i].1]).ok();
        let Some(anchor) = text(first) else { continue };
        let (have, want) = (indent(old_lines[first]), indent(anchor));
        if have == want || anchor.trim_start() != old_lines[first].trim_start() {
            continue;
        }
        // Either the file has `shift` in front of every line of `old`, or the reverse.
        let (shift, add) = match (want.strip_suffix(have), have.strip_suffix(want)) {
            (Some(p), _) => (p, true),
            (_, Some(p)) => (p, false),
            _ => continue,
        };
        let moved = |l: &str| -> Option<String> {
            if l.trim().is_empty() {
                Some(l.to_string())
            } else if add {
                Some(format!("{shift}{l}"))
            } else {
                l.strip_prefix(shift).map(str::to_string)
            }
        };
        let same = old_lines.iter().enumerate().all(|(i, l)| {
            text(i).is_some_and(|t| {
                if l.trim().is_empty() {
                    t.trim().is_empty()
                } else {
                    moved(l).as_deref() == Some(t)
                }
            })
        });
        if !same {
            continue;
        }
        if found.is_some() {
            return None;
        }
        // `new` may already be indented correctly; then the intent is unclear.
        let new_first = new.lines().find(|l| !l.trim().is_empty());
        if new_first.is_some_and(|l| indent(l) == want) {
            return None;
        }
        let shifted: Option<Vec<String>> = new.split('\n').map(moved).collect();
        let from = window[0].0;
        let mut to = window[window.len() - 1].1;
        if delete_lines {
            to = memchr::memchr(b'\n', &body[to..]).map_or(body.len(), |i| to + i + 1);
        }
        found = Some((from, to - from, shifted?.join("\n")));
    }
    found
}

/// Where an edit applies, and the text that goes there.
struct Located {
    /// Start of every match; an edit is applied only when there is exactly one.
    hits: Vec<usize>,
    old_len: usize,
    new: String,
    /// The indentation of `old` and `new` was shifted to match the file.
    adjusted: bool,
}

fn locate_edit(body: &[u8], old: &str, new: &str) -> Located {
    let nl = fileio::detect_newline(body);
    // Match exactly first; for CRLF files also try the model's LF text as CRLF.
    let mut old_b = old.as_bytes().to_vec();
    let mut new_s = new.to_string();
    let mut hits = find_all(body, &old_b);
    let mut converted = false;
    if hits.is_empty() && nl == Newline::CrLf && old.contains('\n') && !old.contains("\r\n") {
        let conv = fileio::to_newline(old, Newline::CrLf).into_bytes();
        let conv_hits = find_all(body, &conv);
        if !conv_hits.is_empty() {
            old_b = conv;
            hits = conv_hits;
            converted = true;
        }
    }
    if nl == Newline::CrLf && (converted || !old.contains('\n')) && !new.contains("\r\n") {
        new_s = fileio::to_newline(new, Newline::CrLf);
    }

    let mut adjusted = false;
    if hits.is_empty()
        && let Some((pos, len, shifted)) = reindented_match(body, old, new)
    {
        old_b = body[pos..pos + len].to_vec();
        hits = vec![pos];
        new_s = if nl == Newline::CrLf {
            fileio::to_newline(&shifted, Newline::CrLf)
        } else {
            shifted
        };
        adjusted = true;
    }
    Located {
        hits,
        old_len: old_b.len(),
        new: new_s,
        adjusted,
    }
}

/// One replacement asked of `edit`.
struct Change<'a> {
    old: &'a str,
    new: &'a str,
    /// Replace every match instead of requiring exactly one.
    all: bool,
}

/// The replacements in the arguments of one `edit` call, in order.
fn requested_changes(args: &Map<String, Value>) -> Result<Vec<Change<'_>>, ToolOutput> {
    let bad = |m: String| ToolOutput::err(ErrorClass::InvalidArgs, format!("error: {m}"));
    let mut objects = vec![args];
    match args.get("more") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                objects.push(item.as_object().ok_or_else(|| {
                    bad("each entry of 'more' must be an object with 'old' and 'new'".into())
                })?);
            }
        }
        Some(_) => {
            return Err(bad(
                "'more' must be a list of objects with 'old' and 'new'".into()
            ));
        }
    }
    let count = objects.len();
    let mut changes = Vec::with_capacity(count);
    for (i, o) in objects.into_iter().enumerate() {
        let change = req_str(o, "old").and_then(|old| {
            let (new, all) = (req_str(o, "new")?, opt_bool(o, "all")?);
            if old.is_empty() {
                return Err(bad("'old' must not be empty. To insert text, set 'old' to an existing line next to the spot and repeat that line in 'new'.".into()));
            }
            Ok(Change { old, new, all })
        });
        changes.push(change.map_err(|e| in_edit(e, i, count))?);
    }
    Ok(changes)
}

/// Say which of several edits an error is about, and that none was made.
fn in_edit(mut e: ToolOutput, index: usize, count: usize) -> ToolOutput {
    if count > 1 {
        let text = e.text.trim_start_matches("error: ");
        e.text = format!(
            "error: edit {} of {count} failed, so none was made: {text}",
            index + 1
        );
    }
    e
}

/// A change that was applied, for the report to the model.
struct Applied {
    /// Where the (first) replacement starts in the text as it is now.
    pos: usize,
    count: usize,
    old_lines: String,
    new_lines: String,
    adjusted: bool,
}

/// Apply `changes` one after the other, each to the result of the previous one.
/// The first that doesn't fit ends it, with its index and an error.
fn apply_changes(
    rel: &str,
    body: &[u8],
    changes: &[Change<'_>],
    max_bytes: u64,
) -> Result<(Vec<u8>, Vec<Applied>), (usize, ToolOutput)> {
    let mut body = body.to_vec();
    let mut applied: Vec<Applied> = Vec::with_capacity(changes.len());
    for (i, c) in changes.iter().enumerate() {
        let l = locate_edit(&body, c.old, c.new);
        if l.hits.is_empty() || (l.hits.len() > 1 && !c.all) {
            return Err((i, edit_refused(rel, &body, c, &l.hits)));
        }
        let count = l.hits.len() as u64;
        let size = body.len() as u64 - count * l.old_len as u64 + count * l.new.len() as u64;
        if size > max_bytes {
            return Err((
                i,
                ToolOutput::err(
                    ErrorClass::TooLarge,
                    format!("error: edited {rel} would exceed the size limit"),
                ),
            ));
        }
        let mut updated = Vec::with_capacity(size as usize);
        let mut from = 0;
        for &pos in &l.hits {
            updated.extend_from_slice(&body[from..pos]);
            updated.extend_from_slice(l.new.as_bytes());
            from = pos + l.old_len;
        }
        updated.extend_from_slice(&body[from..]);

        // Earlier changes further down have moved.
        for a in &mut applied {
            let before = l.hits.iter().filter(|&&p| p < a.pos).count();
            a.pos = (a.pos + before * l.new.len()).saturating_sub(before * l.old_len);
        }
        let pos = l.hits[0];
        applied.push(Applied {
            pos,
            count: l.hits.len(),
            old_lines: whole_lines(&body, pos, pos + l.old_len),
            new_lines: whole_lines(&updated, pos, pos + l.new.len()),
            adjusted: l.adjusted,
        });
        body = updated;
    }
    Ok((body, applied))
}

/// Text kept from each side of a change for the report to the model.
const MAX_REPORTED_LINES: usize = 16 * 1024;
/// Size of a report after which further changes are only counted.
const MAX_EDIT_REPORT: usize = 64 * 1024;

/// The lines that `from..to` touches, cut when they are very long.
fn whole_lines(buf: &[u8], from: usize, to: usize) -> String {
    let start = buf[..from]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let end = buf[to..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(buf.len(), |i| to + i);
    // Minified files have lines of megabytes, and this is only for the report.
    let text = String::from_utf8_lossy(&buf[start..end.min(start + 2 * MAX_REPORTED_LINES)]);
    text::clip(&text.replace('\r', ""), MAX_REPORTED_LINES)
}

/// Why `old` can't be replaced, and what to do about it.
fn edit_refused(rel: &str, body: &[u8], c: &Change<'_>, hits: &[usize]) -> ToolOutput {
    if hits.is_empty() {
        let mut msg = format!("error: 'old' not found in {rel}.");
        match best_edit_match(&String::from_utf8_lossy(body), c.old) {
            Some((line, snippet, ratio)) => msg.push_str(&format!(
                " Closest region (~{}% similar) near L{line}:\n{snippet}\nCopy the exact text (including indentation) and retry.",
                (ratio * 100.0) as u32
            )),
            None => msg.push_str(" Read the file to verify the exact lines before retrying."),
        }
        return ToolOutput::err(ErrorClass::EditMiss, msg);
    }
    let lines: Vec<String> = hits
        .iter()
        .take(5)
        .map(|&p| format!("L{}", line_of(body, p)))
        .collect();
    ToolOutput::err(
        ErrorClass::EditAmbiguous,
        format!(
            "error: 'old' matched {} locations in {rel} ({}). Add the line before or after it to both 'old' and 'new' so it matches once, or set all: true to replace every one.",
            hits.len(),
            lines.join(", ")
        ),
    )
}

/// `current` after an `edit` with these arguments, exactly as it would be
/// written, or `None` when the edit would be refused.
pub(crate) fn preview_edit(current: &str, args: &Value) -> Option<String> {
    let changes = requested_changes(args.as_object()?).ok()?;
    let max = Limits::default().max_edit_bytes;
    let (body, _) = apply_changes("", current.as_bytes(), &changes, max).ok()?;
    Some(String::from_utf8_lossy(&body).into_owned())
}

fn handle_edit(env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
    let raw = tri!(req_str(args, "path"));
    let changes = tri!(requested_changes(args));
    let real = match env.ws.resolve(raw) {
        Ok(p) => p,
        Err(e) => return path_err(e),
    };
    let (mut file, _) = match open_existing(env, raw, &real) {
        Ok(v) => v,
        Err(out) => return out,
    };
    let rel = env.ws.rel(&real);
    let data = match fileio::read_limited(&mut file, env.limits.max_edit_bytes) {
        Ok(d) => d,
        Err(e) => {
            return ToolOutput::err(
                ErrorClass::TooLarge,
                format!("error: cannot edit {rel}: {e}"),
            );
        }
    };
    drop(file);
    if fileio::looks_binary(&data) {
        return ToolOutput::err(
            ErrorClass::Binary,
            format!("error: {rel} is a binary file; refusing to edit"),
        );
    }
    let mut tb = match TextBody::decode(&data) {
        Ok(tb) => tb,
        Err(e) => return ToolOutput::err(ErrorClass::Io, format!("error: cannot edit {rel}: {e}")),
    };
    let applied = match apply_changes(&rel, &tb.body, &changes, env.limits.max_edit_bytes) {
        Ok((body, applied)) => {
            tb.body = body;
            applied
        }
        Err((i, e)) => return in_edit(e, i, changes.len()),
    };
    let bytes = match tb.encode() {
        Ok(b) => b,
        Err(e) => return ToolOutput::err(ErrorClass::Io, format!("error: {e}")),
    };
    if let Err(e) = fileio::atomic_write(env.ws, &real, &bytes) {
        return path_err(e);
    }
    let mut text = format!("edited {rel}");
    if applied.len() > 1 {
        text.push_str(&format!(" ({} edits)", applied.len()));
    }
    if applied.iter().any(|a| a.adjusted) {
        text.push_str(" (indentation adjusted to match the file)");
    }
    for (i, a) in applied.iter().enumerate() {
        if text.len() > MAX_EDIT_REPORT {
            text.push_str(&format!("\n({} more edits not shown)", applied.len() - i));
            break;
        }
        let line = line_of(&tb.body, a.pos.min(tb.body.len()));
        text.push('\n');
        text.push_str(&edit_preview(&rel, line, &a.old_lines, &a.new_lines));
        if a.count > 1 {
            text.push_str(&format!("\n(and {} more like this)", a.count - 1));
        }
    }
    ToolOutput::ok(text).mutated()
}

// ---------- write ----------

fn handle_write(env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
    let raw = tri!(req_str(args, "path"));
    let content = tri!(req_str(args, "content"));
    if content.len() as u64 > env.limits.max_edit_bytes {
        return ToolOutput::err(
            ErrorClass::TooLarge,
            "error: content exceeds the write size limit",
        );
    }
    let real = match env.ws.resolve(raw) {
        Ok(p) => p,
        Err(e) => return path_err(e),
    };
    let rel = env.ws.rel(&real);
    let mut text = content.to_string();
    let mut encoding = Encoding::Utf8;
    match fs::symlink_metadata(&real) {
        Ok(m) if m.is_dir() => {
            return ToolOutput::err(ErrorClass::IsDir, format!("error: is a directory: {raw}"));
        }
        Ok(m) if !m.is_file() => {
            return ToolOutput::err(
                ErrorClass::NotRegular,
                format!("error: not a regular file: {raw}"),
            );
        }
        Ok(_) => {
            // Preserve the existing file's encoding/BOM and newline style.
            if let Ok((mut f, _)) = env.ws.open_file(&real)
                && let Ok(head) = read_head(&mut f, fileio::BINARY_SNIFF_BYTES)
            {
                encoding = Encoding::sniff(&head);
                if fileio::detect_newline(&head) == Newline::CrLf && !text.contains("\r\n") {
                    text = fileio::to_newline(&text, Newline::CrLf);
                }
            }
            if encoding == Encoding::Utf8Bom {
                text = text.trim_start_matches('\u{feff}').to_string();
            }
        }
        Err(_) => {}
    }
    let tb = TextBody {
        encoding,
        body: text.into_bytes(),
    };
    let bytes = match tb.encode() {
        Ok(b) => b,
        Err(e) => return ToolOutput::err(ErrorClass::Io, format!("error: {e}")),
    };
    if let Err(e) = fileio::atomic_write(env.ws, &real, &bytes) {
        return path_err(e);
    }
    let n_lines = content.lines().count();
    ToolOutput::ok(format!(
        "wrote {rel} ({n_lines} lines, {} bytes)",
        bytes.len()
    ))
    .mutated()
}

// ---------- find ----------

fn handle_find(env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
    let pattern = tri!(opt_str(args, "pattern")).filter(|p| !p.is_empty());
    let glob_pat = tri!(opt_str(args, "glob")).filter(|g| !g.is_empty());
    let raw_dir = tri!(opt_str(args, "path"))
        .filter(|p| !p.is_empty())
        .unwrap_or(".");
    let base = match env.ws.resolve(raw_dir) {
        Ok(p) => p,
        Err(e) => return path_err(e),
    };
    if !base.exists() {
        return not_found(env.ws, raw_dir, &base);
    }
    let glob = match glob_pat.map(globset::Glob::new) {
        None => None,
        Some(Ok(g)) => Some(g.compile_matcher()),
        Some(Err(e)) => {
            return ToolOutput::err(ErrorClass::InvalidArgs, format!("error: invalid glob: {e}"));
        }
    };
    let regex = pattern.map(|p| {
        regex::RegexBuilder::new(p)
            .case_insensitive(true)
            .size_limit(1 << 20)
            .build()
            .or_else(|_| {
                regex::RegexBuilder::new(&regex::escape(p))
                    .case_insensitive(true)
                    .build()
            })
    });
    let regex = match regex {
        None => None,
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => {
            return ToolOutput::err(
                ErrorClass::InvalidArgs,
                format!("error: invalid pattern: {e}"),
            );
        }
    };

    let SearchResult {
        hits,
        considered,
        sample,
        note,
        hit_cap,
    } = search(env, &base, glob.as_ref(), regex.as_ref(), false);
    if hits.is_empty() {
        let what = match pattern {
            Some(p) => format!("no matches for {p:?} across {considered} file(s)"),
            None => format!("no files matched glob={:?}", glob_pat.unwrap_or("*")),
        };
        let samples = if sample.is_empty() {
            "(none)".to_string()
        } else {
            sample.join(", ")
        };
        let elsewhere = if base != env.ws.root() {
            let hints = search(env, env.ws.root(), glob.as_ref(), regex.as_ref(), true);
            matches_elsewhere(&hints.hits)
        } else {
            String::new()
        };
        return ToolOutput::empty(
            ErrorClass::EmptySearch,
            format!("{what} under {raw_dir:?}. Sample files: {samples}{elsewhere}{note}"),
        );
    }
    let mut out = hits.join("\n");
    if regex.is_none() && considered > hits.len() {
        out.push_str(&format!("\n...({} more files)", considered - hits.len()));
    }
    if hit_cap {
        out.push_str(&format!(
            "\n...(capped at {} hits; narrow path or glob)",
            env.limits.max_search_hits
        ));
    }
    out.push_str(&note);
    ToolOutput::ok(out)
}

const SHOW_HINTS: usize = 5;

struct SearchResult {
    hits: Vec<String>,
    considered: usize,
    sample: Vec<String>,
    note: String,
    hit_cap: bool,
}

/// A fallback search needs only the first few matches and one more to
/// distinguish a partial list. Normal glob listings keep their exact count.
fn search(
    env: &ToolEnv<'_>,
    base: &Path,
    glob: Option<&globset::GlobMatcher>,
    regex: Option<&regex::Regex>,
    hint_only: bool,
) -> SearchResult {
    let deadline = Instant::now() + env.limits.search_deadline;
    let max_hits = if hint_only {
        env.limits.max_search_hits.min(SHOW_HINTS + 1)
    } else {
        env.limits.max_search_hits
    };
    let mut stats = WalkStats::default();
    let mut considered = 0usize;
    let mut sample: Vec<String> = Vec::new();
    let mut hits: Vec<String> = Vec::new();
    let mut skipped_large = 0usize;
    let mut skipped_binary = 0usize;
    let mut hit_cap = false;

    let mut visit = |real: &Path, rel: String| -> bool {
        if let Some(g) = glob {
            let name = rel.rsplit('/').next().unwrap_or(&rel);
            if !g.is_match(&rel) && !g.is_match(name) {
                return true;
            }
        }
        considered += 1;
        if sample.len() < 10 {
            sample.push(rel.clone());
        }
        let Some(rx) = regex else {
            if hits.len() < max_hits {
                hits.push(rel);
            }
            return !hint_only || hits.len() < max_hits;
        };
        if fs::metadata(real).map(|m| m.len()).unwrap_or(0) > env.limits.max_search_file_bytes {
            skipped_large += 1;
            return true;
        }
        let Ok((mut f, _)) = env.ws.open_file(real) else {
            return true;
        };
        let Ok(head) = read_head(&mut f, fileio::BINARY_SNIFF_BYTES) else {
            return true;
        };
        if fileio::looks_binary(&head) || Encoding::sniff(&head).is_utf16() {
            skipped_binary += 1;
            return true;
        }
        let input = head.as_slice().chain(BufReader::new(f));
        for (n, line) in BoundedLines::new(input, 64 * 1024).enumerate() {
            let Ok(line) = line else { break };
            if let Some(m) = rx.find(&line.text) {
                let t = line.text.trim();
                let shown = if t.len() <= 160 {
                    t.to_string()
                } else {
                    let s = text::floor_boundary(&line.text, m.start().saturating_sub(60));
                    format!("...{}", text::clip(&line.text[s..], 157))
                };
                hits.push(format!("{rel}:{}: {shown}", n + 1));
                if hits.len() >= max_hits {
                    hit_cap = true;
                    return false;
                }
            }
            if Instant::now() > deadline {
                return false;
            }
        }
        true
    };

    if base.is_file() {
        let rel = env.ws.rel(base);
        visit(base, rel);
    } else {
        walk::walk_files(
            env.ws,
            base,
            env.limits.max_walk_files,
            Some(deadline),
            &mut stats,
            |f| visit(&f.real, f.rel),
        );
    }

    let mut notes: Vec<String> = Vec::new();
    if stats.truncated || Instant::now() > deadline {
        notes.push("search stopped early (time/file limit); narrow path or glob".into());
    }
    if skipped_large > 0 {
        notes.push(format!("{skipped_large} large file(s) skipped"));
    }
    if skipped_binary > 0 && regex.is_some() {
        notes.push(format!("{skipped_binary} binary file(s) skipped"));
    }
    let note = if notes.is_empty() {
        String::new()
    } else {
        format!("\n[{}]", notes.join("; "))
    };

    SearchResult {
        hits,
        considered,
        sample,
        note,
        hit_cap,
    }
}

fn matches_elsewhere(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut s = format!(
        "\nThe same search from the workspace root matches {}:",
        if lines.len() > SHOW_HINTS {
            "elsewhere (first few)"
        } else {
            "elsewhere"
        }
    );
    for l in lines.iter().take(SHOW_HINTS) {
        s.push_str("\n  ");
        s.push_str(l);
    }
    s
}

// ---------- exec ----------

/// Run a command the user gave to Whim directly, without a permission check.
pub(crate) fn run_user_command(env: &ToolEnv<'_>, cmd: &str) -> ToolOutput {
    let mut args = Map::new();
    args.insert("cmd".into(), json!(cmd));
    handle_exec(env, &args)
}

fn handle_exec(env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
    let cmd = tri!(req_str(args, "cmd"));
    if cmd.trim().is_empty() {
        return ToolOutput::err(ErrorClass::InvalidArgs, "error: 'cmd' is required");
    }
    if tri!(opt_bool(args, "background")) {
        return start_background(env, cmd);
    }
    let timeout = match tri!(opt_f64(args, "timeout")) {
        Some(t) if t.is_finite() && t > 0.0 => {
            Duration::from_secs_f64(t).min(env.limits.max_exec_timeout)
        }
        _ => env.limits.exec_timeout,
    };
    let res = match process::run_command(
        cmd,
        env.ws.root(),
        timeout,
        env.limits.max_exec_output_bytes,
        env.cancel,
    ) {
        Ok(r) => r,
        Err(e) => {
            return ToolOutput::err(
                ErrorClass::ExecFail,
                format!("error: failed to start command: {e}"),
            );
        }
    };
    let mut parts = Vec::new();
    if !res.stdout.trim().is_empty() {
        parts.push(res.stdout.trim_end().to_string());
    }
    if !res.stderr.trim().is_empty() {
        parts.push(format!("[stderr]\n{}", res.stderr.trim_end()));
    }
    let mut body = if parts.is_empty() {
        "(no output)".to_string()
    } else {
        parts.join("\n")
    };
    if res.truncated {
        body.push_str(&format!(
            "\n[output truncated: {} stdout + {} stderr bytes total]",
            res.stdout_bytes, res.stderr_bytes
        ));
    }
    // Any command may have changed files; treat every completed exec as a mutation.
    let mut out = if res.cancelled {
        ToolOutput::err(
            ErrorClass::Interrupted,
            format!(
                "error: command interrupted after {}ms\n{body}",
                res.duration_ms
            ),
        )
    } else if res.timed_out {
        ToolOutput::err(
            ErrorClass::ExecTimeout,
            format!(
                "error: command timed out after {}ms and was stopped (use background: true for servers and watchers)\n{body}",
                res.duration_ms
            ),
        )
    } else if res.exit_code != 0 {
        ToolOutput::err(
            ErrorClass::ExecFail,
            format!("exit {} ({}ms)\n{body}", res.exit_code, res.duration_ms),
        )
    } else {
        ToolOutput::ok(format!("exit 0 ({}ms)\n{body}", res.duration_ms))
    };
    out.exit_code = Some(res.exit_code);
    out.mutated = true;
    out
}

/// How long a new background command is watched, so that one that fails at once
/// (port in use, typo) is reported in the same step.
const START_WATCH: Duration = Duration::from_millis(1000);
const DEFAULT_UNTIL_WAIT: f64 = 30.0;
const MAX_JOB_WAIT: f64 = 120.0;

fn job_line(j: &JobInfo) -> String {
    let secs = j.ran_for.as_secs();
    match j.state {
        JobState::Running => format!("{} is running ({secs}s)", j.id),
        JobState::Stopped => format!("{} was stopped after {secs}s", j.id),
        JobState::Exited(Some(c)) => format!("{} ended with exit {c} after {secs}s", j.id),
        JobState::Exited(None) => format!("{} was ended by a signal after {secs}s", j.id),
    }
}

fn job_text(first: String, out: &JobOutput) -> String {
    let mut s = first;
    if out.omitted > 0 {
        s.push_str(&format!("\n[{} earlier bytes not kept]", out.omitted));
    }
    s.push('\n');
    s.push_str(match out.text.trim() {
        "" => "(no new output)",
        _ => out.text.trim_end(),
    });
    s
}

fn start_background(env: &ToolEnv<'_>, cmd: &str) -> ToolOutput {
    let started = env
        .jobs
        .start(cmd, env.ws.root())
        .and_then(|id| env.jobs.read(&id, START_WATCH, None, env.cancel));
    let out = match started {
        Ok(o) => o,
        Err(e) => return ToolOutput::err(ErrorClass::ExecFail, format!("error: {e}")),
    };
    let text = job_text(job_line(&out.info), &out);
    match out.info.state {
        JobState::Running | JobState::Exited(Some(0)) => ToolOutput::ok(text),
        _ => ToolOutput::err(ErrorClass::ExecFail, text),
    }
    .mutated()
}

fn handle_job(env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
    let id = tri!(opt_str(args, "id")).map_or("", str::trim);
    let stop = tri!(opt_bool(args, "stop"));
    let until = tri!(opt_str(args, "until")).filter(|u| !u.is_empty());
    let wait = tri!(opt_f64(args, "wait"))
        .filter(|w| w.is_finite())
        .unwrap_or(if until.is_some() {
            DEFAULT_UNTIL_WAIT
        } else {
            0.0
        });
    if id.is_empty() {
        if stop {
            return ToolOutput::err(ErrorClass::InvalidArgs, "error: 'id' is required to stop");
        }
        let jobs = env.jobs.list();
        let lines: Vec<String> = jobs
            .iter()
            .map(|j| format!("{}: {}", job_line(j), text::clip(&j.cmd, 200)))
            .collect();
        return ToolOutput::ok(if lines.is_empty() {
            "no background commands".to_string()
        } else {
            lines.join("\n")
        });
    }
    let res = if stop {
        env.jobs.stop(id)
    } else {
        let wait = Duration::from_secs_f64(wait.clamp(0.0, MAX_JOB_WAIT));
        env.jobs.read(id, wait, until, env.cancel)
    };
    let out = match res {
        Ok(o) => o,
        Err(e) => return ToolOutput::err(ErrorClass::NotFound, format!("error: {e}")),
    };
    let mut first = job_line(&out.info);
    if let Some(u) = until.filter(|_| !stop && !out.matched) {
        first.push_str(&format!("; {u:?} has not appeared in its output"));
    }
    ToolOutput::ok(job_text(first, &out))
}

// ---------- read_obs ----------

fn handle_read_obs(env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
    let id = tri!(req_str(args, "id"));
    let start = tri!(opt_int(args, "start")).unwrap_or(1).max(1) as usize;
    let end = tri!(opt_int(args, "end"))
        .map(|e| e.max(1) as usize)
        .unwrap_or(start + 199);
    env.obs.read_range(id.trim(), start, end)
}

fn handle_load_tools_placeholder(_: &ToolEnv<'_>, _: &Map<String, Value>) -> ToolOutput {
    ToolOutput::err(
        ErrorClass::Internal,
        "error: load_tools is handled by the registry",
    )
}

/// Whim's compact default registry.
///
/// Core tools stay small so local models keep tool-call accuracy and prompt
/// evaluation cost low. `load_tools` is core so optional tools are actually
/// discoverable through the provider request.
pub fn default_registry() -> ToolRegistry {
    let path_obj = |props: Value, required: &[&str]| json!({"type": "object", "properties": props, "required": required});
    ToolRegistry::new(vec![
        ToolSpec {
            name: "read",
            description: "Read file lines or list a directory.",
            parameters: path_obj(
                json!({"path": {"type": "string"}, "start": {"type": "integer"}, "end": {"type": "integer"}}),
                &["path"],
            ),
            capability: None,
            core: true,
            handler: handle_read,
        },
        ToolSpec {
            name: "edit",
            description: "Replace exact unique text in a file. To insert, repeat an existing line in old and new. all: replace every match. more: further edits to the same file.",
            parameters: path_obj(
                json!({"path": {"type": "string"}, "old": {"type": "string"}, "new": {"type": "string"}, "all": {"type": "boolean"}, "more": {"type": "array", "items": path_obj(json!({"old": {"type": "string"}, "new": {"type": "string"}}), &["old", "new"])}}),
                &["path", "old", "new"],
            ),
            capability: Some(Capability::Write),
            core: true,
            handler: handle_edit,
        },
        ToolSpec {
            name: "write",
            description: "Write full content to a file.",
            parameters: path_obj(
                json!({"path": {"type": "string"}, "content": {"type": "string"}}),
                &["path", "content"],
            ),
            capability: Some(Capability::Write),
            core: true,
            handler: handle_write,
        },
        ToolSpec {
            name: "find",
            description: "Find files by glob and/or regex content match.",
            parameters: json!({"type": "object", "properties": {"pattern": {"type": "string"}, "glob": {"type": "string"}, "path": {"type": "string"}}}),
            capability: None,
            core: true,
            handler: handle_find,
        },
        ToolSpec {
            name: "exec",
            description: "Run a shell command in the workspace.",
            parameters: json!({"type": "object", "properties": {"cmd": {"type": "string"}, "timeout": {"type": "number"}, "background": {"type": "boolean"}}, "required": ["cmd"]}),
            capability: Some(Capability::Exec),
            core: true,
            handler: handle_exec,
        },
        // Declared from the start: adding a tool in the middle of a task would
        // change the prompt prefix and throw away the server's cache of it.
        ToolSpec {
            name: "job",
            description: "New output of a background command. Can wait seconds or until text appears, or stop it.",
            parameters: json!({"type": "object", "properties": {"id": {"type": "string"}, "wait": {"type": "number"}, "until": {"type": "string"}, "stop": {"type": "boolean"}}}),
            capability: None,
            core: true,
            handler: handle_job,
        },
        ToolSpec {
            name: LOAD_TOOLS,
            description: "Activate optional tools.",
            parameters: json!({"type": "object", "properties": {"names": {"type": "array", "items": {"type": "string"}}}}),
            capability: None,
            core: true,
            handler: handle_load_tools_placeholder,
        },
        ToolSpec {
            name: "read_obs",
            description: "Read lines from a stored observation (e.g. obs_0001).",
            parameters: path_obj(
                json!({"id": {"type": "string"}, "start": {"type": "integer"}, "end": {"type": "integer"}}),
                &["id"],
            ),
            capability: None,
            core: false,
            handler: handle_read_obs,
        },
    ])
}
