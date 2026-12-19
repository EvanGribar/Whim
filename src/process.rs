//! Bounded, cancellable subprocess execution for the `exec` tool.
//!
//! This is process *management*, not isolation. Commands run with the user's
//! own privileges, filesystem access and network access; the workspace is only
//! the working directory. Environment filtering removes variables that look
//! like credentials as best-effort hygiene, not as a security boundary.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const SECRET_SUBSTRINGS: &[&str] = &[
    "API_KEY",
    "APIKEY",
    "SECRET",
    "TOKEN",
    "PASSWORD",
    "PASSWD",
    "CREDENTIAL",
    "PRIVATE_KEY",
    "ACCESS_KEY",
    "AUTH_KEY",
    "SESSION_KEY",
    "COOKIE",
];
const SECRET_SUFFIXES: &[&str] = &["_KEY", "_PAT", "_PWD"];

/// True when an environment variable name looks like it holds a credential.
pub fn is_secret_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_SUBSTRINGS.iter().any(|s| upper.contains(s))
        || SECRET_SUFFIXES.iter().any(|s| upper.ends_with(s))
}

/// Environment for child processes: the current environment minus secret-looking names.
pub fn filtered_env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(k, _)| !is_secret_env_name(k))
        .collect()
}

#[derive(Debug, Clone)]
pub struct ExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub cancelled: bool,
    pub truncated: bool,
    pub duration_ms: u64,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
}

/// Keeps the first and last `cap/2` bytes of a stream; memory stays O(cap).
#[derive(Debug)]
struct BoundedSink {
    head_cap: usize,
    tail_cap: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
}

impl BoundedSink {
    fn new(cap: usize) -> Self {
        let cap = cap.max(64);
        Self {
            head_cap: cap / 2,
            tail_cap: cap - cap / 2,
            head: Vec::new(),
            tail: VecDeque::new(),
            total: 0,
        }
    }

    fn feed(&mut self, mut chunk: &[u8]) {
        self.total += chunk.len() as u64;
        if self.head.len() < self.head_cap {
            let take = (self.head_cap - self.head.len()).min(chunk.len());
            self.head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        if chunk.len() >= self.tail_cap {
            self.tail.clear();
            self.tail.extend(&chunk[chunk.len() - self.tail_cap..]);
            return;
        }
        let overflow = (self.tail.len() + chunk.len()).saturating_sub(self.tail_cap);
        self.tail.drain(..overflow);
        self.tail.extend(chunk);
    }

    fn truncated(&self) -> bool {
        self.total > (self.head.len() + self.tail.len()) as u64
    }

    fn render(&self) -> String {
        let mut data = self.head.clone();
        if self.truncated() {
            let omitted = self.total - (self.head.len() + self.tail.len()) as u64;
            data.extend_from_slice(format!("\n...[{omitted} bytes omitted]...\n").as_bytes());
        }
        data.extend(self.tail.iter());
        String::from_utf8_lossy(&data).into_owned()
    }
}

fn spawn_drain(
    mut stream: impl Read + Send + 'static,
    sink: Arc<Mutex<BoundedSink>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => sink
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .feed(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

#[cfg(unix)]
fn kill_tree(child: &mut Child) {
    // The child leads its own process group (process_group(0)); kill the group.
    // SAFETY: killpg with a pid we spawned.
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
    let _ = child.kill();
}

#[cfg(windows)]
fn kill_tree(child: &mut Child) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
}

fn shell_command(cmd: &str) -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(cmd);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(cmd);
        c
    }
}

/// Run a shell command with a timeout, process-tree kill and bounded output.
///
/// stdout/stderr are drained concurrently into bounded sinks, so a command
/// producing gigabytes of output never grows Whim's memory beyond roughly
/// 2 x `max_output_bytes`, and the child never blocks on a full pipe. Setting
/// `cancel` kills the process tree promptly.
pub fn run_command(
    cmd: &str,
    cwd: &Path,
    timeout: Duration,
    max_output_bytes: usize,
    cancel: Option<&AtomicBool>,
) -> std::io::Result<ExecResult> {
    let start = Instant::now();
    let mut command = shell_command(cmd);
    command
        .current_dir(cwd)
        .env_clear()
        .envs(filtered_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = command.spawn()?;
    let out_sink = Arc::new(Mutex::new(BoundedSink::new(max_output_bytes)));
    let err_sink = Arc::new(Mutex::new(BoundedSink::new(max_output_bytes)));
    let readers = [
        child
            .stdout
            .take()
            .map(|s| spawn_drain(s, out_sink.clone())),
        child
            .stderr
            .take()
            .map(|s| spawn_drain(s, err_sink.clone())),
    ];

    let deadline = start + timeout.max(Duration::from_millis(100));
    let mut timed_out = false;
    let mut cancelled = false;
    let mut delay = Duration::from_millis(1);
    let status = loop {
        match child.try_wait()? {
            Some(status) => break Some(status),
            None => {
                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                    cancelled = true;
                    break None;
                }
                let now = Instant::now();
                if now >= deadline {
                    timed_out = true;
                    break None;
                }
                thread::sleep(delay.min(deadline - now));
                delay = (delay * 2).min(Duration::from_millis(20));
            }
        }
    };
    if status.is_none() {
        kill_tree(&mut child);
        let _ = child.wait();
    }
    // Grandchildren that escaped the group may hold the pipes open; never hang on them.
    let join_deadline = Instant::now() + Duration::from_secs(2);
    for handle in readers.into_iter().flatten() {
        while !handle.is_finished() && Instant::now() < join_deadline {
            thread::sleep(Duration::from_millis(5));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }

    let exit_code = match status {
        Some(s) => s.code().unwrap_or(-1),
        None => -1,
    };
    let out = out_sink.lock().unwrap_or_else(|e| e.into_inner());
    let err = err_sink.lock().unwrap_or_else(|e| e.into_inner());
    Ok(ExecResult {
        exit_code,
        stdout: out.render(),
        stderr: err.render(),
        timed_out,
        cancelled,
        truncated: out.truncated() || err.truncated(),
        duration_ms: start.elapsed().as_millis() as u64,
        stdout_bytes: out.total,
        stderr_bytes: err.total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sink_keeps_head_and_tail() {
        let mut s = BoundedSink::new(64);
        for i in 0..1000u32 {
            s.feed(format!("{i:04}\n").as_bytes());
        }
        let r = s.render();
        assert!(r.starts_with("0000\n"));
        assert!(r.ends_with("0999\n"));
        assert!(r.contains("bytes omitted"));
        assert!(s.head.len() + s.tail.len() <= 64);
        assert_eq!(s.total, 5000);
    }

    #[test]
    fn secret_names() {
        assert!(is_secret_env_name("OPENAI_API_KEY"));
        assert!(is_secret_env_name("GITHUB_TOKEN"));
        assert!(is_secret_env_name("aws_secret_access_key"));
        assert!(is_secret_env_name("STRIPE_KEY"));
        assert!(!is_secret_env_name("PATH"));
        assert!(!is_secret_env_name("HOME"));
    }

    #[cfg(unix)]
    #[test]
    fn exit_code_stdout_and_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_command(
            "echo out; echo err >&2; exit 3",
            dir.path(),
            Duration::from_secs(10),
            4096,
            None,
        )
        .unwrap();
        assert_eq!(r.exit_code, 3);
        assert_eq!(r.stdout, "out\n");
        assert_eq!(r.stderr, "err\n");
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let r = run_command(
            "sleep 30 & sleep 30; wait",
            dir.path(),
            Duration::from_millis(300),
            4096,
            None,
        )
        .unwrap();
        assert!(r.timed_out);
        assert_eq!(r.exit_code, -1);
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "took {:?}",
            t.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn huge_output_is_bounded_while_running() {
        let dir = tempfile::tempdir().unwrap();
        // ~50 MB of output; memory held stays at the 8 KB cap.
        let r = run_command(
            "head -c 50000000 /dev/zero | tr '\\0' 'a'",
            dir.path(),
            Duration::from_secs(30),
            8192,
            None,
        )
        .unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.truncated);
        assert_eq!(r.stdout_bytes, 50_000_000);
        assert!(r.stdout.len() < 8192 + 100);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_flag_stops_command() {
        let dir = tempfile::tempdir().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            f2.store(true, Ordering::SeqCst);
        });
        let r = run_command(
            "sleep 30",
            dir.path(),
            Duration::from_secs(60),
            4096,
            Some(&flag),
        )
        .unwrap();
        assert!(r.cancelled);
    }

    #[cfg(unix)]
    #[test]
    fn secrets_not_inherited() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-only env mutation; name is unique to this test.
        unsafe { std::env::set_var("WHIM_TEST_ONLY_API_KEY", "should-not-leak-123") };
        let r = run_command("env", dir.path(), Duration::from_secs(10), 1 << 20, None).unwrap();
        assert!(!r.stdout.contains("should-not-leak-123"));
    }
}
