//! Background commands: dev servers, watchers and other programs that should
//! keep running while the agent does something else.
//!
//! A background command gets its own process group (Unix) or Job Object
//! (Windows), like every other command, and never outlives the session: all of
//! them are killed when the [`JobStore`] is dropped, when Whim exits on Ctrl-C,
//! and when Whim is ended by SIGTERM, SIGHUP or SIGQUIT. Only SIGKILL (Unix) or a process
//! that moves itself to another session can leave something behind.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::process;

/// Most background commands running at the same time.
pub const MAX_RUNNING: usize = 8;
/// Finished commands stay listed, up to this many entries in total.
const MAX_LISTED: usize = 32;
/// Newest output kept per command.
const BUFFER_BYTES: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(20);
/// How long a stopped command may take to shut down before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Running,
    /// Ended by itself; `None` when a signal ended it.
    Exited(Option<i32>),
    /// Ended by [`JobStore::stop`].
    Stopped,
}

/// The newest `BUFFER_BYTES` of a command's output.
#[derive(Default)]
struct Tail {
    buf: VecDeque<u8>,
    total: u64,
    closed: bool,
}

impl Tail {
    fn feed(&mut self, chunk: &[u8]) {
        self.total += chunk.len() as u64;
        let chunk = &chunk[chunk.len().saturating_sub(BUFFER_BYTES)..];
        let drop = (self.buf.len() + chunk.len()).saturating_sub(BUFFER_BYTES);
        self.buf.drain(..drop);
        self.buf.extend(chunk);
    }

    /// Output after byte `from`, how much of that is no longer kept, and where
    /// to continue: a character that has only partly arrived is left for later.
    fn since(&self, from: u64) -> (String, u64, u64) {
        let start = self.total - self.buf.len() as u64;
        let skip = from.saturating_sub(start) as usize;
        let mut bytes: Vec<u8> = self.buf.iter().skip(skip).copied().collect();
        if !self.closed {
            let cut = (1..=bytes.len().min(3)).find(|n| {
                std::str::from_utf8(&bytes[bytes.len() - n..])
                    .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
            });
            bytes.truncate(bytes.len() - cut.unwrap_or(0));
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let end = start + (skip + bytes.len()) as u64;
        (text, start.saturating_sub(from), end)
    }

    fn contains(&mut self, needle: &str) -> bool {
        memchr::memmem::find(self.buf.make_contiguous(), needle.as_bytes()).is_some()
    }
}

struct Job {
    id: String,
    cmd: String,
    child: Child,
    #[cfg(windows)]
    group: Option<process::Job>,
    tail: Arc<Mutex<Tail>>,
    started: Instant,
    ended: Option<Duration>,
    state: JobState,
    /// Output up to here was already returned.
    read_to: u64,
}

/// What is known about one background command.
#[derive(Debug, Clone)]
pub struct JobInfo {
    pub id: String,
    pub cmd: String,
    pub state: JobState,
    /// Time since it started, or how long it ran.
    pub ran_for: Duration,
}

#[derive(Debug, Clone)]
pub struct JobOutput {
    pub info: JobInfo,
    /// Output since the previous read.
    pub text: String,
    /// Bytes of that output that were dropped because there was too much.
    pub omitted: u64,
    /// Whether the text waited for has appeared (at any time since the start).
    pub matched: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Job {
    fn info(&self) -> JobInfo {
        JobInfo {
            id: self.id.clone(),
            cmd: self.cmd.clone(),
            state: self.state,
            ran_for: self.ended.unwrap_or_else(|| self.started.elapsed()),
        }
    }

    /// Notice that the command has ended, and end what it left running.
    fn poll(&mut self) {
        if self.state == JobState::Running
            && let Ok(Some(status)) = self.child.try_wait()
        {
            self.finish(JobState::Exited(status.code()));
        }
    }

    fn finish(&mut self, state: JobState) {
        self.kill_group();
        #[cfg(unix)]
        live::remove(self.child.id());
        self.ended = Some(self.started.elapsed());
        self.state = state;
    }

    fn kill_group(&self) {
        #[cfg(unix)]
        process::signal_group(self.child.id(), libc::SIGKILL);
        #[cfg(windows)]
        match &self.group {
            Some(j) => j.terminate(),
            None => process::taskkill(&self.child),
        }
    }

    /// Ask the command to stop. Windows has no equivalent of SIGTERM that works
    /// for every program, so there it is killed directly.
    fn terminate(&self) {
        #[cfg(unix)]
        process::signal_group(self.child.id(), libc::SIGTERM);
        #[cfg(windows)]
        self.kill_group();
    }

    fn kill(&mut self) {
        self.poll();
        if self.state != JobState::Running {
            return;
        }
        self.kill_group();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finish(JobState::Stopped);
    }
}

/// The background commands of one session.
#[derive(Default)]
pub struct JobStore {
    jobs: Mutex<Vec<Job>>,
    count: Mutex<u32>,
}

impl JobStore {
    /// Start `cmd` and return its id. Its stdout and stderr are kept together,
    /// in the order they were written.
    pub fn start(&self, cmd: &str, cwd: &Path) -> Result<String, String> {
        let mut jobs = lock(&self.jobs);
        jobs.iter_mut().for_each(Job::poll);
        let running = jobs.iter().filter(|j| j.state == JobState::Running);
        if running.count() >= MAX_RUNNING {
            return Err(format!(
                "{MAX_RUNNING} background commands are already running; stop one first"
            ));
        }
        let fail = |e: std::io::Error| format!("failed to start command: {e}");
        let (mut reader, writer) = std::io::pipe().map_err(fail)?;
        let mut command = process::shell_command(cmd);
        command
            .current_dir(cwd)
            .env_clear()
            .envs(process::filtered_env())
            .stdin(std::process::Stdio::null())
            .stdout(writer.try_clone().map_err(fail)?)
            .stderr(writer);
        process::own_group(&mut command);
        #[cfg(unix)]
        live::install();
        #[cfg(windows)]
        let group = process::Job::new();
        let child = command.spawn().map_err(fail)?;
        #[cfg(unix)]
        live::add(child.id());
        #[cfg(windows)]
        let group = group.filter(|g| g.assign(&child));
        // The command still holds our copies of the pipe's write end; output
        // would never end while they are open.
        drop(command);

        let tail = Arc::new(Mutex::new(Tail::default()));
        let sink = tail.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => lock(&sink).feed(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            lock(&sink).closed = true;
        });

        let id = {
            let mut n = lock(&self.count);
            *n += 1;
            format!("job{n}")
        };
        if jobs.len() >= MAX_LISTED
            && let Some(i) = jobs.iter().position(|j| j.state != JobState::Running)
        {
            jobs.remove(i);
        }
        jobs.push(Job {
            id: id.clone(),
            cmd: cmd.to_string(),
            child,
            #[cfg(windows)]
            group,
            tail,
            started: Instant::now(),
            ended: None,
            state: JobState::Running,
            read_to: 0,
        });
        Ok(id)
    }

    fn with<T>(&self, id: &str, f: impl FnOnce(&mut Job) -> T) -> Result<T, String> {
        let mut jobs = lock(&self.jobs);
        match jobs.iter_mut().find(|j| j.id == id) {
            Some(j) => {
                j.poll();
                Ok(f(j))
            }
            None => {
                let known: Vec<&str> = jobs.iter().map(|j| j.id.as_str()).collect();
                Err(match known.is_empty() {
                    true => {
                        format!("no background command {id:?}: none was started in this session")
                    }
                    false => format!("no background command {id:?} (known: {})", known.join(", ")),
                })
            }
        }
    }

    /// Wait up to `wait` for the command to print `until` or to end, then return
    /// its output since the previous read.
    pub fn read(
        &self,
        id: &str,
        wait: Duration,
        until: Option<&str>,
        cancel: Option<&AtomicBool>,
    ) -> Result<JobOutput, String> {
        let deadline = Instant::now() + wait;
        let mut drained_by: Option<Instant> = None;
        loop {
            let (running, matched, closed) = self.with(id, |j| {
                let mut t = lock(&j.tail);
                (
                    j.state == JobState::Running,
                    until.is_some_and(|u| t.contains(u)),
                    t.closed,
                )
            })?;
            let now = Instant::now();
            // Output written just before the end may still be in the pipe.
            let drained =
                closed || now >= *drained_by.get_or_insert(now + Duration::from_millis(300));
            if running {
                drained_by = None;
            }
            let cancelled = cancel.is_some_and(|c| c.load(Ordering::SeqCst));
            if matched || cancelled || (!running && drained) || (running && now >= deadline) {
                return self.with(id, |j| {
                    let t = lock(&j.tail);
                    let (text, omitted, end) = t.since(j.read_to);
                    j.read_to = end;
                    drop(t);
                    JobOutput {
                        info: j.info(),
                        text,
                        omitted,
                        matched,
                    }
                });
            }
            thread::sleep(POLL);
        }
    }

    /// Stop a command and everything it started, then return its last output.
    /// Stopping one that has already ended is not an error.
    pub fn stop(&self, id: &str) -> Result<JobOutput, String> {
        let was_running = self.with(id, |j| {
            let running = j.state == JobState::Running;
            if running {
                j.terminate();
            }
            running
        })?;
        let deadline = Instant::now() + STOP_GRACE;
        while Instant::now() < deadline {
            let done = self.with(id, |j| {
                if was_running && j.state == JobState::Exited(None) {
                    j.state = JobState::Stopped; // ended by our signal
                }
                j.state != JobState::Running
            })?;
            if done {
                break;
            }
            thread::sleep(POLL);
        }
        self.with(id, Job::kill)?;
        self.read(id, Duration::ZERO, None, None)
    }

    pub fn list(&self) -> Vec<JobInfo> {
        let mut jobs = lock(&self.jobs);
        jobs.iter_mut().for_each(Job::poll);
        jobs.iter().map(Job::info).collect()
    }

    pub fn running(&self) -> usize {
        let running = |j: &JobInfo| j.state == JobState::Running;
        self.list().iter().filter(|j| running(j)).count()
    }

    pub fn kill_all(&self) {
        lock(&self.jobs).iter_mut().for_each(Job::kill);
    }
}

impl Drop for JobStore {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// Kill every background command of this process. For exits that don't run
/// destructors. (On Windows, closing the Job Object handle does this.)
pub fn kill_all_on_exit() {
    #[cfg(unix)]
    live::kill();
}

/// Process groups that must not outlive Whim, readable from a signal handler.
#[cfg(unix)]
mod live {
    use std::sync::Once;
    use std::sync::atomic::{AtomicI32, Ordering};

    // More than MAX_RUNNING: tests hold several stores in one process.
    static GROUPS: [AtomicI32; 64] = [const { AtomicI32::new(0) }; 64];

    pub(super) fn add(pid: u32) {
        for slot in &GROUPS {
            let free = slot.compare_exchange(0, pid as i32, Ordering::SeqCst, Ordering::SeqCst);
            if free.is_ok() {
                return;
            }
        }
    }

    pub(super) fn remove(pid: u32) {
        for slot in &GROUPS {
            let _ = slot.compare_exchange(pid as i32, 0, Ordering::SeqCst, Ordering::SeqCst);
        }
    }

    /// Async-signal-safe: atomics and `kill(2)` only.
    pub(super) fn kill() {
        for slot in &GROUPS {
            let pid = slot.swap(0, Ordering::SeqCst);
            if pid > 1 {
                // SAFETY: signals a process group this process created.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        }
    }

    extern "C" fn on_signal(sig: libc::c_int) {
        kill();
        // SAFETY: both are async-signal-safe. The signal is delivered again, now
        // with its default action, once this handler returns.
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            libc::raise(sig);
        }
    }

    /// Handle SIGTERM, SIGHUP and SIGQUIT (Ctrl-\) from now on, unless something else already does
    /// (or `nohup` made Whim ignore them).
    pub(super) fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            for sig in [libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
                // SAFETY: plain sigaction calls with zeroed, valid structs.
                unsafe {
                    let mut old: libc::sigaction = std::mem::zeroed();
                    if libc::sigaction(sig, std::ptr::null(), &mut old) != 0
                        || old.sa_sigaction != libc::SIG_DFL
                    {
                        continue;
                    }
                    let mut new: libc::sigaction = std::mem::zeroed();
                    new.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
                    libc::sigaction(sig, &new, std::ptr::null_mut());
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn tail_keeps_the_newest_output_and_counts_the_rest() {
        let mut t = Tail::default();
        t.feed(b"hello ");
        t.feed(b"world");
        assert_eq!(t.since(0), ("hello world".into(), 0, 11));
        assert_eq!(t.since(6), ("world".into(), 0, 11));
        assert_eq!(t.since(11), (String::new(), 0, 11));
        t.feed(&[b'!', 0xe2, 0x9c]);
        assert_eq!(t.since(11), ("!".into(), 0, 12));
        t.feed(&[0x93]);
        assert_eq!(t.since(12), ("✓".into(), 0, 15));
        t.feed(&[0xe2]);
        t.closed = true;
        assert_eq!(t.since(15), ("\u{fffd}".into(), 0, 16));
        let mut t = Tail::default();
        t.feed(b"hello world");
        t.feed(&vec![b'x'; BUFFER_BYTES]);
        let (text, omitted, _) = t.since(6);
        assert_eq!((text.len(), omitted), (BUFFER_BYTES, 5));
        t.feed(&vec![b'y'; 3 * BUFFER_BYTES]);
        assert!(t.buf.len() == BUFFER_BYTES && !t.contains("x"));
    }

    // `echo` and `exit` mean the same to sh and cmd.exe.
    #[test]
    fn output_is_returned_once_and_exit_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let s = JobStore::default();
        let id = s.start("echo ready&& exit 3", dir.path()).unwrap();
        let out = s.read(&id, LONG, None, None).unwrap();
        assert_eq!(out.text.trim(), "ready");
        assert_eq!(out.info.state, JobState::Exited(Some(3)));
        let out = s.read(&id, LONG, Some("ready"), None).unwrap();
        assert!(out.text.is_empty() && out.matched);
        assert_eq!(s.running(), 0);
        assert!(s.read("job9", LONG, None, None).unwrap_err().contains(&id));
    }

    #[cfg(unix)]
    #[test]
    fn waits_for_text_and_stops_the_whole_group() {
        let dir = tempfile::tempdir().unwrap();
        let s = JobStore::default();
        let id = s
            .start(
                "sleep 0.2; echo listening >&2; sleep 60 & echo $!; wait",
                dir.path(),
            )
            .unwrap();
        let t = Instant::now();
        let out = s.read(&id, LONG, Some("listening"), None).unwrap();
        assert!(out.matched && t.elapsed() < Duration::from_secs(5));
        assert_eq!(out.info.state, JobState::Running);
        let end = s.stop(&id).unwrap();
        assert_eq!(end.info.state, JobState::Stopped);
        assert!(t.elapsed() < Duration::from_secs(5));
        assert_eq!(s.running(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_ignores_sigterm_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let s = JobStore::default();
        let id = s
            .start(
                "trap '' TERM; echo up; while :; do sleep 0.1; done",
                dir.path(),
            )
            .unwrap();
        s.read(&id, LONG, Some("up"), None).unwrap();
        assert_eq!(s.stop(&id).unwrap().info.state, JobState::Stopped);
    }

    #[test]
    fn dropping_the_store_ends_commands_and_running_ones_are_limited() {
        let dir = tempfile::tempdir().unwrap();
        let long = if cfg!(windows) {
            "ping -n 4 127.0.0.1 >nul & echo late> late.txt"
        } else {
            "sleep 2; echo late > late.txt"
        };
        let s = JobStore::default();
        for _ in 0..MAX_RUNNING {
            s.start(long, dir.path()).unwrap();
        }
        assert!(s.start(long, dir.path()).unwrap_err().contains("stop one"));
        let t = Instant::now();
        drop(s);
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        thread::sleep(Duration::from_secs(4));
        assert!(!dir.path().join("late.txt").exists());
    }

    #[test]
    fn cancel_ends_a_wait_but_not_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let s = JobStore::default();
        let long = if cfg!(windows) {
            "ping -n 20 127.0.0.1 >nul"
        } else {
            "sleep 20"
        };
        let id = s.start(long, dir.path()).unwrap();
        let out = s.read(&id, LONG, None, Some(&AtomicBool::new(true)));
        assert_eq!(out.unwrap().info.state, JobState::Running);
    }
}
