//! stdio transport: the server is a child process speaking newline-delimited
//! JSON-RPC on stdin/stdout.
//!
//! The child runs in its own process group (Unix) or a new process group and
//! job object (Windows), so the terminal's Ctrl-C, which interrupts the
//! current turn, does not also kill the server. Closing stdin asks it to
//! exit; it is killed if it does not within a short grace.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::transport::{
    Era, McpError, Pending, Reply, Transport, answer_server_request, is_cancelled,
    notification_message, request_message,
};
use crate::process::filtered_env;
use crate::secret::Secret;

/// Largest single message accepted from a server.
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const STDERR_TAIL_BYTES: usize = 4096;
const EXIT_GRACE: Duration = Duration::from_millis(1500);

type Waiters = Mutex<HashMap<u64, Sender<Result<Reply, McpError>>>>;

struct WriteJob {
    bytes: Vec<u8>,
    done: Sender<Result<(), McpError>>,
}

struct Shared {
    lsp: bool,
    writer: Mutex<Option<Sender<WriteJob>>>,
    writer_busy: AtomicBool,
    waiters: Waiters,
    alive: AtomicBool,
    /// Last bytes the server wrote to stderr, plus any non-JSON stdout lines.
    diag: Mutex<VecDeque<u8>>,
}

impl Shared {
    fn encode(&self, msg: &Value) -> Result<Vec<u8>, McpError> {
        let mut line = serde_json::to_vec(msg).map_err(|e| McpError::Protocol(e.to_string()))?;
        if self.lsp {
            let mut framed = format!("Content-Length: {}\r\n\r\n", line.len()).into_bytes();
            framed.append(&mut line);
            Ok(framed)
        } else {
            line.push(b'\n');
            Ok(line)
        }
    }

    fn write(&self, msg: &Value) -> Result<(), McpError> {
        self.write_deadline(msg, None, None)
    }

    fn write_deadline(
        &self,
        msg: &Value,
        deadline: Option<Instant>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), McpError> {
        if is_cancelled(cancel) {
            return Err(McpError::Cancelled);
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(McpError::Timeout);
        }
        let bytes = self.encode(msg)?;
        let (tx, rx) = channel();
        {
            let guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let writer = guard
                .as_ref()
                .ok_or_else(|| McpError::Closed("server stdin is closed".into()))?;
            writer
                .send(WriteJob { bytes, done: tx })
                .map_err(|_| McpError::Closed("server stdin is closed".into()))?;
        }
        if deadline.is_none() && cancel.is_none() {
            return rx
                .recv()
                .unwrap_or_else(|_| Err(McpError::Closed("server stdin is closed".into())));
        }
        loop {
            if is_cancelled(cancel) {
                return Err(McpError::Cancelled);
            }
            let wait = match deadline {
                Some(d) => {
                    let now = Instant::now();
                    if now >= d {
                        return Err(McpError::Timeout);
                    }
                    (d - now).min(Duration::from_millis(50))
                }
                None => Duration::from_millis(50),
            };
            match rx.recv_timeout(wait) {
                Ok(res) => return res,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(McpError::Closed("server stdin is closed".into()));
                }
            }
        }
    }

    fn note(&self, bytes: &[u8]) {
        let mut d = self.diag.lock().unwrap_or_else(|e| e.into_inner());
        d.extend(bytes);
        while d.len() > STDERR_TAIL_BYTES {
            d.pop_front();
        }
    }

    fn fail_all(&self, why: &str) {
        let waiters: Vec<_> = {
            let mut guard = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
            self.alive.store(false, Ordering::SeqCst);
            guard.drain().collect()
        };
        for (_, tx) in waiters {
            let _ = tx.send(Err(McpError::Closed(why.to_string())));
        }
    }
}

pub struct StdioTransport {
    shared: Arc<Shared>,
    child: Mutex<Option<Child>>,
    #[cfg(windows)]
    job: Mutex<Option<crate::process::Job>>,
}

/// Servers being shut down. Each is told to exit (stdin closed) at once and
/// reaped on its own thread, so several servers shut down in parallel.
static CLOSING: Mutex<Vec<thread::JoinHandle<()>>> = Mutex::new(Vec::new());

/// Wait until every server that was closed has exited or been killed.
/// Call before the process exits so no server outlives Whim.
pub fn finish_shutdowns() {
    let handles = std::mem::take(&mut *CLOSING.lock().unwrap_or_else(|e| e.into_inner()));
    for h in handles {
        let _ = h.join();
    }
}

#[cfg(windows)]
type JobHandle = Option<crate::process::Job>;
#[cfg(not(windows))]
type JobHandle = ();

/// Give a server whose stdin is closed a grace period to exit, then kill
/// whatever is left of its process group or job.
fn reap(mut child: Child, _job: JobHandle, grace: Duration) {
    let deadline = Instant::now() + grace;
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    // Children it left behind (e.g. npx's node) go with the group.
    #[cfg(unix)]
    {
        // SAFETY: signalling the process group created for this server.
        unsafe {
            libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    if let Some(job) = &_job {
        job.terminate();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// On Windows, `npx`, `uvx` and friends are `.cmd`/`.exe` files that
/// `CreateProcess` only finds with the extension, so search PATH with PATHEXT.
#[cfg(windows)]
fn resolve_program(cmd: &str, path: Option<&str>) -> PathBuf {
    let p = Path::new(cmd);
    if p.extension().is_some() || p.components().count() > 1 {
        return p.to_path_buf();
    }
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    for dir in std::env::split_paths(path.unwrap_or_default()) {
        for ext in exts.split(';').filter(|e| !e.is_empty()) {
            let cand = dir.join(format!("{cmd}{ext}"));
            if cand.is_file() {
                return cand;
            }
        }
    }
    p.to_path_buf()
}

#[cfg(not(windows))]
fn resolve_program(cmd: &str, _path: Option<&str>) -> PathBuf {
    PathBuf::from(cmd)
}

impl StdioTransport {
    pub fn spawn(
        command: &str,
        args: &[String],
        env: &[(String, Secret)],
        cwd: &Path,
    ) -> Result<Self, McpError> {
        Self::spawn_rpc(command, args, env, cwd, false)
    }

    pub(crate) fn spawn_rpc(
        command: &str,
        args: &[String],
        env: &[(String, Secret)],
        cwd: &Path,
        lsp: bool,
    ) -> Result<Self, McpError> {
        let mut vars = filtered_env();
        for (k, v) in env {
            vars.retain(|(ek, _)| ek != k);
            vars.push((k.clone(), v.expose().to_string()));
        }
        let path_var = vars
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.clone());
        let program = resolve_program(command, path_var.as_deref());
        let mut cmd = Command::new(&program);
        cmd.args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(vars)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| McpError::Closed(format!("cannot start {}: {e}", program.display())))?;
        #[cfg(windows)]
        let job = Mutex::new(crate::process::Job::new().filter(|j| j.assign(&child)));

        let (write_tx, write_rx) = channel::<WriteJob>();
        let shared = Arc::new(Shared {
            lsp,
            writer: Mutex::new(Some(write_tx)),
            writer_busy: AtomicBool::new(false),
            waiters: Mutex::new(HashMap::new()),
            alive: AtomicBool::new(true),
            diag: Mutex::new(VecDeque::new()),
        });
        if let Some(mut stdin) = child.stdin.take() {
            let s = shared.clone();
            thread::Builder::new()
                .name("whim-mcp-write".into())
                .spawn(move || write_loop(&mut stdin, write_rx, &s))
                .map_err(|e| McpError::Closed(format!("cannot start writer thread: {e}")))?;
        }
        if let Some(out) = child.stdout.take() {
            let s = shared.clone();
            thread::spawn(move || read_loop(out, &s));
        }
        if let Some(mut err) = child.stderr.take() {
            let s = shared.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    match err.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => s.note(&buf[..n]),
                    }
                }
            });
        }
        Ok(Self {
            shared,
            child: Mutex::new(Some(child)),
            #[cfg(windows)]
            job,
        })
    }
}

fn write_loop(stdin: &mut ChildStdin, rx: std::sync::mpsc::Receiver<WriteJob>, shared: &Shared) {
    while let Ok(job) = rx.recv() {
        shared.writer_busy.store(true, Ordering::SeqCst);
        let res = stdin
            .write_all(&job.bytes)
            .and_then(|_| stdin.flush())
            .map_err(|e| McpError::Closed(format!("writing to server: {e}")));
        shared.writer_busy.store(false, Ordering::SeqCst);
        let failed = res.is_err();
        let _ = job.done.send(res);
        if failed {
            break;
        }
    }
}

fn read_frame(reader: &mut impl BufRead, bytes: &mut Vec<u8>) -> std::io::Result<usize> {
    use std::io::{Error, ErrorKind};
    let invalid = || Error::new(ErrorKind::InvalidData, "invalid language server header");
    let mut size = None;
    let mut remaining = 8192u64;
    loop {
        bytes.clear();
        let n = reader.take(remaining).read_until(b'\n', bytes)?;
        if n == 0 || !bytes.ends_with(b"\r\n") {
            return Err(invalid());
        }
        remaining -= n as u64;
        if n == 2 {
            break;
        }
        let header = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        let (key, val) = header.split_once(':').ok_or_else(invalid)?;
        if key.eq_ignore_ascii_case("content-length") {
            if size.is_some() {
                return Err(invalid());
            }
            size = Some(val.trim().parse::<usize>().map_err(|_| invalid())?);
        }
    }
    let n = size
        .filter(|n| (1..=MAX_LINE_BYTES).contains(n))
        .ok_or_else(invalid)?;
    bytes.resize(n, 0);
    reader.read_exact(bytes)?;
    Ok(n)
}

fn read_loop(out: impl Read, shared: &Shared) {
    let mut reader = BufReader::with_capacity(64 * 1024, out);
    let mut line = Vec::new();
    let why = loop {
        line.clear();
        let read = if shared.lsp {
            read_frame(&mut reader, &mut line)
        } else {
            (&mut reader)
                .take(MAX_LINE_BYTES as u64 + 1)
                .read_until(b'\n', &mut line)
        };
        match read {
            Ok(0) => break "server exited".to_string(),
            Ok(_) if line.len() > MAX_LINE_BYTES => {
                break format!("server sent a message over {MAX_LINE_BYTES} bytes");
            }
            Ok(_) => {}
            Err(e) => break format!("reading from server: {e}"),
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(text) else {
            // Servers must not print anything else to stdout, but some do
            // (banners, logs). Keep it for diagnostics instead of failing.
            shared.note(b"[stdout] ");
            shared.note(text.as_bytes());
            shared.note(b"\n");
            continue;
        };
        if let Some((id, reply)) = Reply::from_message(&msg) {
            if let Some(id) = id.as_u64() {
                let tx = shared
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                if let Some(tx) = tx {
                    let _ = tx.send(Ok(reply));
                }
            }
        } else if msg.get("id").is_some()
            && let Some(answer) = answer_server_request(&msg)
        {
            let _ = shared.write(&answer);
        }
        // Notifications (progress, logging, list changes) are ignored.
    };
    shared.fail_all(&why);
}

impl StdioTransport {
    pub(crate) fn start_with_deadline(
        &self,
        id: u64,
        method: &str,
        params: Value,
        deadline: Option<Instant>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Pending, McpError> {
        let (tx, rx) = channel();
        {
            let mut waiters = self
                .shared
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.shared.alive.load(Ordering::SeqCst) {
                return Err(McpError::Closed("server is not running".into()));
            }
            waiters.insert(id, tx);
        }
        if let Err(e) =
            self.shared
                .write_deadline(&request_message(id, method, params), deadline, cancel)
        {
            self.shared
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(e);
        }
        Ok(Pending { id, rx })
    }

    pub(crate) fn notify_with_deadline(
        &self,
        method: &str,
        params: Value,
        deadline: Option<Instant>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), McpError> {
        self.shared
            .write_deadline(&notification_message(method, params), deadline, cancel)
    }

    pub(crate) fn cancel_with_deadline(&self, id: u64, reason: &str, deadline: Option<Instant>) {
        self.shared
            .waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        let (method, params) = if self.shared.lsp {
            ("$/cancelRequest", json!({"id": id}))
        } else {
            (
                "notifications/cancelled",
                json!({"requestId": id, "reason": reason}),
            )
        };
        let _ = self.notify_with_deadline(method, params, deadline, None);
    }
}

impl Transport for StdioTransport {
    fn start(
        &self,
        id: u64,
        method: &str,
        params: Value,
        _headers: &[(String, String)],
    ) -> Result<Pending, McpError> {
        self.start_with_deadline(id, method, params, None, None)
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), McpError> {
        self.notify_with_deadline(method, params, None, None)
    }

    fn cancel(&self, id: u64, reason: &str) {
        self.cancel_with_deadline(id, reason, None);
    }

    fn set_era(&self, _era: &Era) {}

    fn alive(&self) -> bool {
        self.shared.alive.load(Ordering::SeqCst)
    }

    fn diagnostics(&self) -> String {
        let d = self.shared.diag.lock().unwrap_or_else(|e| e.into_inner());
        let bytes: Vec<u8> = d.iter().copied().collect();
        String::from_utf8_lossy(&bytes).trim().to_string()
    }

    fn close(&self) {
        // Closing the writer channel signals EOF once any in-flight write finishes.
        // The writer thread owns ChildStdin, so this never blocks on a stuck write.
        self.shared
            .writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.shared.fail_all("connection closed");
        let Some(child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        #[cfg(windows)]
        let job: JobHandle = self.job.lock().unwrap_or_else(|e| e.into_inner()).take();
        #[cfg(not(windows))]
        let job: JobHandle = ();
        // If a write is blocked on a full pipe, terminate immediately to unblock it.
        let grace = if self.shared.writer_busy.load(Ordering::SeqCst) {
            Duration::ZERO
        } else {
            EXIT_GRACE
        };
        // If no thread can be started, the child still sees EOF on stdin.
        if let Ok(h) = thread::Builder::new()
            .name("whim-mcp-reap".into())
            .spawn(move || reap(child, job, grace))
        {
            CLOSING.lock().unwrap_or_else(|e| e.into_inner()).push(h);
        }
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_fails_immediately_when_server_exits_concurrently() {
        for _ in 0..64 {
            let shared = Arc::new(Shared {
                lsp: false,
                writer: Mutex::new(None),
                writer_busy: AtomicBool::new(false),
                waiters: Mutex::new(HashMap::new()),
                alive: AtomicBool::new(true),
                diag: Mutex::new(VecDeque::new()),
            });
            let transport = Arc::new(StdioTransport {
                shared: shared.clone(),
                child: Mutex::new(None),
                #[cfg(windows)]
                job: Mutex::new(None),
            });
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let s2 = shared.clone();
            let b2 = barrier.clone();
            let killer = thread::spawn(move || {
                b2.wait();
                s2.fail_all("server exited");
            });
            barrier.wait();
            let res = transport.start(1, "tools/call", json!({}), &[]);
            killer.join().unwrap();
            match res {
                Err(McpError::Closed(_)) => {}
                Ok(pending) => {
                    let reply = pending.wait(Instant::now() + Duration::from_millis(200), None);
                    assert!(
                        matches!(reply, Err(McpError::Closed(_))),
                        "expected immediate Closed, got {reply:?}"
                    );
                }
                Err(other) => panic!("expected Closed, got {other:?}"),
            }
        }
    }

    #[test]
    fn lsp_uses_byte_lengths_and_preserves_the_next_message() {
        let mut input = &b"Content-Length: 4\r\nContent-Type: application/json\r\n\r\n\"\xc3\xa9\"Content-Length: 2\r\n\r\n{}"[..];
        let mut bytes = vec![];
        assert_eq!(read_frame(&mut input, &mut bytes).unwrap(), 4);
        assert_eq!(bytes, "\"é\"".as_bytes());
        assert_eq!(read_frame(&mut input, &mut bytes).unwrap(), 2);
        assert_eq!(bytes, b"{}");
    }

    #[test]
    fn reject_missing_duplicate_oversized_and_truncated_frames() {
        for frame in [
            "\r\n",
            "Content-Length: 1\r\nContent-Length: 1\r\n\r\n0",
            "Content-Length: 999999999\r\n\r\n",
            "Content-Length: 7\r\n\r\n{}",
        ] {
            assert!(read_frame(&mut frame.as_bytes(), &mut vec![]).is_err());
        }
    }
}
