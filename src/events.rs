//! Append-only JSONL session event log with crash-recovery inspection.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::redact::Redactor;

pub fn new_session_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    let rand = fastrand::u32(..);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}-{:06x}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        rand & 0xFF_FFFF
    )
}

/// Days since 1970-01-01 to (year, month, day), UTC. (Howard Hinnant's algorithm.)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Writes redacted, append-only JSONL events for one session.
pub struct EventLog {
    pub session_id: String,
    path: Option<PathBuf>,
    file: Option<File>,
    seq: u64,
    redactor: Redactor,
    /// Recent events kept in memory (bounded) for callers and tests.
    recent: std::collections::VecDeque<Value>,
    recent_cap: usize,
}

impl EventLog {
    pub fn new(
        session_id: String,
        path: Option<PathBuf>,
        redactor: Redactor,
    ) -> std::io::Result<Self> {
        let mut seq = 0;
        let file = match &path {
            Some(p) => {
                if let Some(dir) = p.parent() {
                    fs::create_dir_all(dir)?;
                }
                if p.exists() {
                    seq = load_events(p).map(|e| e.len() as u64).unwrap_or(0);
                }
                let mut opts = OpenOptions::new();
                opts.create(true).append(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                Some(opts.open(p)?)
            }
            None => None,
        };
        Ok(Self {
            session_id,
            path,
            file,
            seq,
            redactor,
            recent: Default::default(),
            recent_cap: 512,
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn emit(&mut self, kind: &str, data: Value) -> Value {
        self.seq += 1;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as f64
            / 1000.0;
        let mut rec = Map::new();
        rec.insert("seq".into(), json!(self.seq));
        rec.insert("ts".into(), json!(ts));
        rec.insert("session".into(), json!(self.session_id));
        rec.insert("type".into(), json!(kind));
        if let Value::Object(m) = self.redactor.value(&data) {
            rec.extend(m);
        }
        let rec = Value::Object(rec);
        if let Some(f) = self.file.as_mut() {
            // One write per line keeps lines intact; a failed write must not crash the agent.
            let mut line = serde_json::to_string(&rec).unwrap_or_default();
            line.push('\n');
            let _ = f.write_all(line.as_bytes());
        }
        if self.recent.len() == self.recent_cap {
            self.recent.pop_front();
        }
        self.recent.push_back(rec.clone());
        rec
    }

    pub fn recent(&self) -> impl Iterator<Item = &Value> {
        self.recent.iter()
    }
}

/// Load events, skipping a torn final line from a crash mid-write.
pub fn load_events(path: &Path) -> std::io::Result<Vec<Value>> {
    let f = File::open(path)?;
    let mut out = Vec::new();
    for line in BufReader::new(f).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            out.push(v);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SessionSummary {
    pub session_id: String,
    pub event_count: usize,
    pub turns: u64,
    pub tool_calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cache_n: u64,
    pub prompt_n: u64,
    pub guard_interventions: u64,
    pub compactions: u64,
    pub in_flight_tools: Vec<String>,
    pub final_status: String,
    /// Verification status of the last task (`verified`, `unverified`, ...), if recorded.
    pub verification: Option<String>,
}

fn num(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

pub fn summarize(events: &[Value]) -> SessionSummary {
    let mut s = SessionSummary {
        session_id: events
            .first()
            .and_then(|e| e["session"].as_str())
            .unwrap_or("unknown")
            .to_string(),
        event_count: events.len(),
        turns: 0,
        tool_calls: 0,
        prompt_tokens: 0,
        completion_tokens: 0,
        cache_n: 0,
        prompt_n: 0,
        guard_interventions: 0,
        compactions: 0,
        in_flight_tools: vec![],
        final_status: "incomplete".into(),
        verification: None,
    };
    let mut started: Vec<(String, String)> = Vec::new();
    for ev in events {
        match ev["type"].as_str().unwrap_or("") {
            "turn_start" => s.turns += 1,
            "llm_response" => {
                s.prompt_tokens += num(ev, "prompt_tokens");
                s.completion_tokens += num(ev, "completion_tokens");
                s.cache_n += num(ev, "cache_n");
                s.prompt_n += num(ev, "prompt_n");
            }
            "tool_start" => {
                s.tool_calls += 1;
                started.push((
                    ev["call_id"].as_str().unwrap_or("").to_string(),
                    ev["tool"].as_str().unwrap_or("?").to_string(),
                ));
            }
            "tool_result" => {
                let id = ev["call_id"].as_str().unwrap_or("");
                if let Some(i) = started.iter().position(|(c, _)| c == id) {
                    started.remove(i);
                }
            }
            "loop_guard" => s.guard_interventions += 1,
            "compaction" => s.compactions += num(ev, "count"),
            "verification" => s.verification = ev["status"].as_str().map(str::to_string),
            "session_end" => {
                s.final_status = ev["status"].as_str().unwrap_or("unknown").to_string();
                started.clear();
            }
            _ => {}
        }
    }
    s.in_flight_tools = started.into_iter().map(|(_, t)| t).collect();
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_recovery_detects_in_flight_tool_and_torn_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let red = Redactor::new(vec!["sk-test-secret-value".to_string()]);
        let mut log = EventLog::new("s-test".into(), Some(path.clone()), red).unwrap();
        log.emit("turn_start", json!({"turn": 1}));
        log.emit(
            "llm_response",
            json!({"prompt_tokens": 100, "completion_tokens": 20, "cache_n": 40, "prompt_n": 60}),
        );
        log.emit("tool_start", json!({"call_id": "c1", "tool": "read"}));
        log.emit("tool_result", json!({"call_id": "c1", "tool": "read"}));
        log.emit(
            "tool_start",
            json!({"call_id": "c2", "tool": "exec", "args": {"cmd": "echo sk-test-secret-value"}}),
        );
        drop(log);
        // Torn final line from a crash.
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"seq\": 6, \"ty")
            .unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("sk-test-secret-value"));
        let s = summarize(&load_events(&path).unwrap());
        assert_eq!(s.session_id, "s-test");
        assert_eq!(
            (s.turns, s.tool_calls, s.prompt_tokens, s.cache_n),
            (1, 2, 100, 40)
        );
        assert_eq!(s.in_flight_tools, vec!["exec"]);
        assert_eq!(s.final_status, "incomplete");
        // Reopening continues the sequence.
        let mut log =
            EventLog::new("s-test".into(), Some(path.clone()), Redactor::default()).unwrap();
        assert_eq!(log.emit("x", json!({}))["seq"], 6);
    }

    #[test]
    fn session_id_shape() {
        let id = new_session_id();
        assert_eq!(id.len(), 22, "{id}");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_806), (2026, 12, 19));
    }
}
