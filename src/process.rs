//! Bounded, cancellable subprocess execution for the `exec` tool.
//!
//! This is process *management*, not isolation. Commands run with the user's
//! own privileges, filesystem access and network access; the workspace is only
//! the working directory. Environment filtering removes variables that look
//! like credentials as best-effort hygiene, not as a security boundary.

use std::collections::VecDeque;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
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

    fn render(self) -> String {
        let omitted = self.total - (self.head.len() + self.tail.len()) as u64;
        let mut data = self.head;
        if omitted > 0 {
            data.extend_from_slice(format!("\n...[{omitted} bytes omitted]...\n").as_bytes());
        }
        let (first, second) = self.tail.as_slices();
        data.extend_from_slice(first);
        data.extend_from_slice(second);
        crate::text::into_string_lossy(data)
    }
}

pub(crate) fn shell_command(cmd: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // cmd.exe does its own parsing; MSVCRT-style quoting would mangle
        // commands that contain quotes, so pass the line through untouched.
        let mut c = Command::new("cmd");
        c.raw_arg(format!("/D /S /C \"{cmd}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(cmd);
        c
    }
}

/// How long output is still drained after the command exits (from processes
/// it left running) before they are killed and the pipes are closed.
const EXIT_GRACE: Duration = Duration::from_millis(200);

#[derive(Default)]
struct Outcome {
    status: Option<std::process::ExitStatus>,
    timed_out: bool,
    cancelled: bool,
}

/// Run a shell command with a timeout, process-tree kill and bounded output.
///
/// stdout/stderr are drained while the command runs into bounded sinks, so a
/// command producing gigabytes of output never grows Whim's memory beyond
/// roughly 2 x `max_output_bytes`, and the child never blocks on a full pipe.
///
/// Cleanup is deterministic: when this returns, every process in the
/// command's process group (Unix) or job object (Windows) has been killed,
/// including background jobs the command left behind, and no helper threads
/// remain (Unix uses `poll(2)` on the main thread; Windows reader threads end
/// when the job is terminated). A process that deliberately escapes with
/// `setsid` (Unix) is not tracked; its pipes are closed after a short grace.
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
    let deadline = start + timeout.max(Duration::from_millis(100));
    let mut out = BoundedSink::new(max_output_bytes);
    let mut err = BoundedSink::new(max_output_bytes);
    let outcome = imp::run(&mut command, deadline, cancel, &mut out, &mut err)?;

    let exit_code = match (outcome.timed_out || outcome.cancelled, outcome.status) {
        (false, Some(s)) => s.code().unwrap_or(-1),
        _ => -1,
    };
    Ok(ExecResult {
        exit_code,
        timed_out: outcome.timed_out,
        cancelled: outcome.cancelled,
        truncated: out.truncated() || err.truncated(),
        duration_ms: start.elapsed().as_millis() as u64,
        stdout_bytes: out.total,
        stderr_bytes: err.total,
        stdout: out.render(),
        stderr: err.render(),
    })
}

fn cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::SeqCst))
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::io::AsRawFd;
    use std::os::unix::process::CommandExt;

    pub(crate) fn signal_group(pid: u32, signal: libc::c_int) {
        // SAFETY: signalling a process group we created. After the leader has
        // been reaped its pgid cannot be reused while other members exist, so
        // this only reaches processes the command started (ESRCH otherwise).
        unsafe {
            libc::killpg(pid as libc::pid_t, signal);
        }
    }

    fn kill_group(pid: u32) {
        signal_group(pid, libc::SIGKILL);
    }

    /// Give the command a process group of its own.
    pub(crate) fn own_group(command: &mut Command) {
        command.process_group(0);
    }

    pub(super) fn run(
        command: &mut Command,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
        out: &mut BoundedSink,
        err: &mut BoundedSink,
    ) -> std::io::Result<Outcome> {
        own_group(command);
        let mut child: Child = command.spawn()?;
        let pid = child.id();
        let as_file = |fd: std::os::fd::OwnedFd| std::fs::File::from(fd);
        let mut stdout: Option<std::fs::File> = child.stdout.take().map(|p| as_file(p.into()));
        let mut stderr: Option<std::fs::File> = child.stderr.take().map(|p| as_file(p.into()));
        let mut o = Outcome::default();
        let mut grace_until: Option<Instant> = None;
        let mut buf = vec![0u8; 64 * 1024];

        let result = (|| -> std::io::Result<()> {
            loop {
                if o.status.is_none() {
                    if let Some(st) = child.try_wait()? {
                        o.status = Some(st);
                        kill_group(pid); // background jobs left behind
                        grace_until = Some(Instant::now() + EXIT_GRACE);
                    } else if cancelled(cancel) || Instant::now() >= deadline {
                        if cancelled(cancel) {
                            o.cancelled = true;
                        } else {
                            o.timed_out = true;
                        }
                        kill_group(pid);
                        let _ = child.kill();
                        o.status = Some(child.wait()?);
                        grace_until = Some(Instant::now() + EXIT_GRACE);
                    }
                }
                if stdout.is_none() && stderr.is_none() {
                    if o.status.is_some() {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                if grace_until.is_some_and(|g| Instant::now() >= g) {
                    return Ok(()); // pipes held by escaped processes: stop reading
                }
                let mut fds: Vec<libc::pollfd> = Vec::with_capacity(2);
                for s in [
                    stdout.as_ref().map(|p| p.as_raw_fd()),
                    stderr.as_ref().map(|p| p.as_raw_fd()),
                ]
                .into_iter()
                .flatten()
                {
                    fds.push(libc::pollfd {
                        fd: s,
                        events: libc::POLLIN,
                        revents: 0,
                    });
                }
                let wait_ms = match grace_until {
                    Some(g) => g.saturating_duration_since(Instant::now()),
                    None => deadline.saturating_duration_since(Instant::now()),
                }
                .min(Duration::from_millis(50))
                .as_millis() as libc::c_int;
                // SAFETY: fds points to a valid array of pollfd of the given length.
                let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait_ms) };
                if n < 0 {
                    let e = std::io::Error::last_os_error();
                    if e.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(e);
                }
                for pfd in &fds {
                    if pfd.revents == 0 {
                        continue;
                    }
                    let (pipe, sink): (&mut Option<_>, &mut BoundedSink) =
                        if stdout.as_ref().is_some_and(|p| p.as_raw_fd() == pfd.fd) {
                            (&mut stdout, &mut *out)
                        } else {
                            (&mut stderr, &mut *err)
                        };
                    let read = match pipe.as_mut() {
                        Some(p) => std::io::Read::read(p, &mut buf),
                        None => continue,
                    };
                    match read {
                        Ok(0) => *pipe = None,
                        Ok(k) => sink.feed(&buf[..k]),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => *pipe = None,
                    }
                }
            }
        })();
        // Whatever happened, leave nothing running.
        kill_group(pid);
        if o.status.is_none() {
            let _ = child.kill();
            o.status = child.wait().ok();
        }
        result.map(|_| o)
    }
}

pub(crate) use imp::own_group;
#[cfg(unix)]
pub(crate) use imp::signal_group;
#[cfg(windows)]
pub(crate) use imp::{Job, taskkill};

#[cfg(windows)]
mod imp {
    use super::*;
    use std::io::Read;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    /// A job object that kills every process assigned to it when terminated or closed.
    pub(crate) struct Job(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        pub(crate) fn new() -> Option<Job> {
            // SAFETY: plain Win32 calls with valid pointers; the handle is owned by Job.
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    CloseHandle(h);
                    return None;
                }
                Some(Job(h))
            }
        }
        pub(crate) fn assign(&self, child: &Child) -> bool {
            // SAFETY: both handles are valid for the duration of the call.
            unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) != 0 }
        }
        pub(crate) fn terminate(&self) {
            // SAFETY: valid job handle.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: closing the handle we own; KILL_ON_JOB_CLOSE ends any survivors.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    /// Keep Ctrl-C in Whim's console from reaching the command.
    pub(crate) fn own_group(command: &mut Command) {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    pub(crate) fn taskkill(child: &Child) {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    fn drain(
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

    pub(super) fn run(
        command: &mut Command,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
        out: &mut BoundedSink,
        err: &mut BoundedSink,
    ) -> std::io::Result<Outcome> {
        own_group(command);
        let job = Job::new();
        let mut child = command.spawn()?;
        let in_job = job.as_ref().is_some_and(|j| j.assign(&child));
        let out_sink = Arc::new(Mutex::new(std::mem::replace(out, BoundedSink::new(0))));
        let err_sink = Arc::new(Mutex::new(std::mem::replace(err, BoundedSink::new(0))));
        let readers: Vec<_> = [
            child.stdout.take().map(|s| drain(s, out_sink.clone())),
            child.stderr.take().map(|s| drain(s, err_sink.clone())),
        ]
        .into_iter()
        .flatten()
        .collect();

        let mut o = Outcome::default();
        let mut delay = Duration::from_millis(1);
        loop {
            if let Some(st) = child.try_wait()? {
                o.status = Some(st);
                break;
            }
            if cancelled(cancel) || Instant::now() >= deadline {
                if cancelled(cancel) {
                    o.cancelled = true;
                } else {
                    o.timed_out = true;
                }
                break;
            }
            thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
            delay = (delay * 2).min(Duration::from_millis(20));
        }
        // Let survivors flush briefly, then end the whole tree.
        if o.status.is_some() {
            let grace = Instant::now() + EXIT_GRACE;
            while readers.iter().any(|r| !r.is_finished()) && Instant::now() < grace {
                thread::sleep(Duration::from_millis(5));
            }
        }
        match &job {
            Some(j) if in_job => j.terminate(),
            _ => taskkill(&child),
        }
        let _ = child.kill();
        if o.status.is_none() {
            o.status = child.wait().ok();
        }
        // With every process in the job gone the pipes close and readers end.
        let join_deadline = Instant::now() + Duration::from_secs(5);
        for r in readers {
            while !r.is_finished() && Instant::now() < join_deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if r.is_finished() {
                let _ = r.join();
            }
        }
        *out = std::mem::replace(
            &mut *out_sink.lock().unwrap_or_else(|e| e.into_inner()),
            BoundedSink::new(0),
        );
        *err = std::mem::replace(
            &mut *err_sink.lock().unwrap_or_else(|e| e.into_inner()),
            BoundedSink::new(0),
        );
        Ok(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn sink_keeps_head_and_tail() {
        let mut s = BoundedSink::new(64);
        for i in 0..1000u32 {
            s.feed(format!("{i:04}\n").as_bytes());
        }
        assert!(s.head.len() + s.tail.len() <= 64);
        assert_eq!(s.total, 5000);
        let r = s.render();
        assert!(r.starts_with("0000\n"));
        assert!(r.ends_with("0999\n"));
        assert!(r.contains("bytes omitted"));
    }

    #[test]
    fn sink_preserves_wrapped_tail_and_lossy_utf8() {
        let mut sink = BoundedSink::new(65);
        let mut bytes: Vec<u8> = (0..100).collect();
        bytes[99] = 0xff;
        for chunk in bytes.chunks(7) {
            sink.feed(chunk);
        }
        assert_eq!(sink.head.len() + sink.tail.len(), 65);
        assert_eq!(
            sink.render(),
            format!(
                "{}\n...[35 bytes omitted]...\n{}",
                String::from_utf8_lossy(&bytes[..32]),
                String::from_utf8_lossy(&bytes[67..])
            )
        );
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
    fn background_jobs_are_killed_when_command_exits() {
        let dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let r = run_command(
            "sleep 30 & echo $! > bg.pid; echo started",
            dir.path(),
            Duration::from_secs(20),
            4096,
            None,
        )
        .unwrap();
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "started\n");
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "waited on the background job: {:?}",
            t.elapsed()
        );
        let pid: i32 = std::fs::read_to_string(dir.path().join("bg.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        thread::sleep(Duration::from_millis(100));
        // A killed orphan may linger as a zombie if init does not reap it (containers).
        let alive = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat
                .rsplit(')')
                .next()
                .is_some_and(|rest| !rest.trim_start().starts_with('Z')),
            // SAFETY: probing a pid with signal 0.
            Err(_) => cfg!(not(target_os = "linux")) && unsafe { libc::kill(pid, 0) } == 0,
        };
        assert!(!alive, "background process {pid} survived");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn escaped_process_holding_pipes_does_not_block_return() {
        let dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let r = run_command(
            "setsid sleep 5 & echo done",
            dir.path(),
            Duration::from_secs(20),
            4096,
            None,
        )
        .unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("done"));
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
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

    #[cfg(windows)]
    #[test]
    fn windows_exit_code_stdout_stderr_and_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_command(
            r#"echo "quoted arg"& (echo err)1>&2& exit /b 3"#,
            dir.path(),
            Duration::from_secs(10),
            4096,
            None,
        )
        .unwrap();
        assert_eq!(r.exit_code, 3);
        assert_eq!(r.stdout.trim(), "\"quoted arg\"");
        assert_eq!(r.stderr.trim(), "err");
    }

    #[cfg(windows)]
    #[test]
    fn windows_timeout_kills_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let r = run_command(
            "ping -n 30 127.0.0.1 >nul",
            dir.path(),
            Duration::from_millis(300),
            4096,
            None,
        )
        .unwrap();
        assert!(r.timed_out);
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "took {:?}",
            t.elapsed()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_huge_output_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_command(
            "for /L %i in (1,1,20000) do @echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            dir.path(),
            Duration::from_secs(120),
            8192,
            None,
        )
        .unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.truncated);
        assert!(r.stdout_bytes > 1_000_000);
        assert!(r.stdout.len() < 8192 + 100);
    }

    #[cfg(windows)]
    #[test]
    fn windows_cancel_flag_stops_command() {
        let dir = tempfile::tempdir().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            f2.store(true, Ordering::SeqCst);
        });
        let t = Instant::now();
        let r = run_command(
            "ping -n 30 127.0.0.1 >nul",
            dir.path(),
            Duration::from_secs(60),
            4096,
            Some(&flag),
        )
        .unwrap();
        assert!(r.cancelled);
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "took {:?}",
            t.elapsed()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_background_processes_are_killed_when_command_exits() {
        let dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let r = run_command(
            r#"start /b cmd /c "ping -n 3 127.0.0.1 >nul & echo late> late.txt" & echo started"#,
            dir.path(),
            Duration::from_secs(20),
            4096,
            None,
        )
        .unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("started"));
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "waited: {:?}",
            t.elapsed()
        );
        // The background job would write late.txt after ~2 s if it survived.
        thread::sleep(Duration::from_secs(4));
        assert!(
            !dir.path().join("late.txt").exists(),
            "background process survived"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_secrets_not_inherited() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-only env mutation; name is unique to this test.
        unsafe { std::env::set_var("WHIM_TEST_ONLY_WIN_API_KEY", "should-not-leak-456") };
        let r = run_command("set", dir.path(), Duration::from_secs(10), 1 << 20, None).unwrap();
        assert!(r.exit_code == 0);
        assert!(!r.stdout.contains("should-not-leak-456"));
    }
}
