//! Deterministic detection of repeated unsuccessful agent actions (no model cost).

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::tools::{ErrorClass, ToolOutput};

static SEARCH_CMD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(grep|rg|ripgrep|find|ack|ag|git\s+grep|findstr|select-string)\b")
        .expect("valid regex")
});

/// Fingerprint of a tool invocation.
///
/// Arguments are compared exactly (object keys are canonically ordered by
/// serde_json). Shell commands are deliberately *not* whitespace-normalized:
/// `echo "a  b"` and `echo "a b"` are different commands.
pub fn fingerprint(tool: &str, args: &Value) -> u64 {
    let mut h = DefaultHasher::new();
    tool.hash(&mut h);
    serde_json::to_string(args).unwrap_or_default().hash(&mut h);
    h.finish()
}

pub fn is_search_action(tool: &str, args: &Value) -> bool {
    match tool {
        "find" => true,
        "exec" => args
            .get("cmd")
            .and_then(Value::as_str)
            .is_some_and(|c| SEARCH_CMD.is_match(c)),
        _ => false,
    }
}

fn is_low_yield_search(tool: &str, args: &Value, out: &ToolOutput) -> bool {
    if !is_search_action(tool, args) {
        return false;
    }
    if out.error_class == ErrorClass::EmptySearch || !out.ok {
        return true;
    }
    let body = out.text.trim();
    body.starts_with("exit 0") && (body.contains("(no output)") || body.lines().count() <= 1)
}

fn hint_for(tool: &str, class: ErrorClass) -> &'static str {
    match tool {
        "edit" => {
            "Read the target lines with `read` and copy them exactly into `old`; if they appear more than once, add the line before or after them to both `old` and `new`."
        }
        "read" => "Use `find` with a glob to confirm the actual path instead of guessing.",
        "find" => {
            "Broaden the pattern, drop `glob`, or list the top-level directory with `read` path='.'."
        }
        "exec" if class == ErrorClass::ExecTimeout => {
            "Run a narrower command or inspect the script before re-running."
        }
        "exec" if class == ErrorClass::PermissionDenied => {
            "Shell execution is not permitted; continue with file tools or ask the user."
        }
        "exec" => {
            "Read the failing output carefully and fix the underlying file or command before re-running."
        }
        _ => "Change your arguments or strategy before retrying.",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Allow,
    Nudge,
    Block,
    Stop,
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub action: Action,
    pub reason: String,
    pub hint: &'static str,
}

impl Decision {
    fn allow() -> Self {
        Self {
            action: Action::Allow,
            reason: String::new(),
            hint: "",
        }
    }

    pub fn notice(&self) -> String {
        let tag = match self.action {
            Action::Allow => "allow",
            Action::Nudge => "nudge",
            Action::Block => "block",
            Action::Stop => "stop",
        };
        let mut s = format!("[whim:{tag}] {}", self.reason);
        if !self.hint.is_empty() {
            s.push_str(&format!("\nNext: {}", self.hint));
        }
        s
    }
}

/// Policies:
/// - An identical call that already failed, with no successful mutation since,
///   is blocked before execution; blocked identical repeats count toward
///   `max_identical_repeats`, after which it stops.
/// - Consecutive low-yield searches nudge, then stop.
/// - A global streak of consecutive failures stops.
#[derive(Debug)]
pub struct LoopGuard {
    pub max_identical_repeats: u32,
    pub search_streak_nudge: u32,
    pub search_streak_stop: u32,
    pub max_consecutive_errors: u32,
    failed_at: HashMap<u64, (u64, u32)>,
    epoch: u64,
    search_streak: u32,
    error_streak: u32,
    pub interventions: u32,
}

impl Default for LoopGuard {
    fn default() -> Self {
        Self {
            max_identical_repeats: 2,
            search_streak_nudge: 3,
            search_streak_stop: 5,
            max_consecutive_errors: 6,
            failed_at: HashMap::new(),
            epoch: 0,
            search_streak: 0,
            error_streak: 0,
            interventions: 0,
        }
    }
}

impl LoopGuard {
    /// Forget failed calls when the user starts a new task: they may have fixed
    /// the cause themselves, so trying again is not a loop.
    pub fn new_task(&mut self) {
        self.failed_at.clear();
    }

    pub fn pre_check(&mut self, tool: &str, args: &Value) -> Decision {
        let fp = fingerprint(tool, args);
        if let Some((epoch, count)) = self.failed_at.get_mut(&fp)
            && *epoch == self.epoch
        {
            self.interventions += 1;
            if *count >= self.max_identical_repeats {
                return Decision {
                    action: Action::Stop,
                    reason: format!(
                        "repeated_failure:{tool} ({}x unchanged)",
                        count.saturating_add(1)
                    ),
                    hint: hint_for(tool, ErrorClass::None),
                };
            }
            *count = count.saturating_add(1);
            return Decision {
                action: Action::Block,
                reason: format!(
                    "identical failed `{tool}` call blocked (no successful changes since it failed)"
                ),
                hint: hint_for(tool, ErrorClass::None),
            };
        }
        Decision::allow()
    }

    pub fn record(&mut self, tool: &str, args: &Value, out: &ToolOutput) -> Decision {
        let fp = fingerprint(tool, args);
        let low_yield = is_low_yield_search(tool, args, out);
        if out.ok {
            self.error_streak = 0;
            if out.mutated {
                self.epoch += 1;
                self.failed_at.remove(&fp);
            }
        } else {
            self.error_streak += 1;
            let entry = self.failed_at.entry(fp).or_insert((self.epoch, 0));
            if entry.0 == self.epoch {
                entry.1 += 1;
            } else {
                *entry = (self.epoch, 1);
            }
        }
        if low_yield {
            self.search_streak += 1;
        } else if out.ok
            && (matches!(tool, "read" | "edit" | "write") || is_search_action(tool, args))
        {
            self.search_streak = 0;
        }

        if self.error_streak >= self.max_consecutive_errors {
            self.interventions += 1;
            return Decision {
                action: Action::Stop,
                reason: format!("error_streak ({} consecutive failures)", self.error_streak),
                hint: "Inspect the workspace state manually before retrying.",
            };
        }
        if self.search_streak >= self.search_streak_stop {
            self.interventions += 1;
            return Decision {
                action: Action::Stop,
                reason: format!(
                    "search_streak ({} consecutive low-yield searches)",
                    self.search_streak
                ),
                hint: hint_for("find", ErrorClass::EmptySearch),
            };
        }
        if self.search_streak >= self.search_streak_nudge {
            self.interventions += 1;
            return Decision {
                action: Action::Nudge,
                reason: format!(
                    "{} consecutive searches returned no useful matches",
                    self.search_streak
                ),
                hint: "Stop varying grep/find terms. List directories with `read` path='.' or check filenames directly.",
            };
        }
        if !out.ok && out.error_class == ErrorClass::PermissionDenied {
            return Decision {
                action: Action::Nudge,
                reason: "permission denied".into(),
                hint: hint_for(tool, out.error_class),
            };
        }
        Decision::allow()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fail() -> ToolOutput {
        ToolOutput::err(ErrorClass::EditMiss, "miss")
    }

    #[test]
    fn shell_whitespace_is_significant() {
        let a = fingerprint("exec", &json!({"cmd": "echo \"a  b\""}));
        let b = fingerprint("exec", &json!({"cmd": "echo \"a b\""}));
        assert_ne!(
            a, b,
            "commands differing only inside quotes must not be conflated"
        );
        let c = fingerprint("exec", &json!({"cmd": "printf '%s\\n'   x"}));
        let d = fingerprint("exec", &json!({"cmd": "printf '%s\\n' x"}));
        assert_ne!(c, d);
        // Key order in the arguments object does not matter.
        assert_eq!(
            fingerprint("edit", &json!({"a": 1, "b": 2})),
            fingerprint("edit", &json!({"b": 2, "a": 1}))
        );
    }

    #[test]
    fn repeated_failure_blocks_then_stops() {
        let mut g = LoopGuard::default();
        let args = json!({"path": "app.py", "old": "bad", "new": "good"});
        assert_eq!(g.pre_check("edit", &args).action, Action::Allow);
        g.record("edit", &args, &fail());
        assert_eq!(g.pre_check("edit", &args).action, Action::Block);
        assert_eq!(g.interventions, 1);
        let stop = g.pre_check("edit", &args);
        assert_eq!(stop.action, Action::Stop);
        assert_eq!(stop.reason, "repeated_failure:edit (3x unchanged)");
        assert_eq!(g.interventions, 2);
    }

    #[test]
    fn max_identical_repeats_one_stops_on_first_repeat() {
        let mut g = LoopGuard {
            max_identical_repeats: 1,
            ..Default::default()
        };
        let args = json!({"path": "app.py", "old": "bad", "new": "good"});
        assert_eq!(g.pre_check("edit", &args).action, Action::Allow);
        g.record("edit", &args, &fail());
        let stop = g.pre_check("edit", &args);
        assert_eq!(stop.action, Action::Stop);
        assert_eq!(stop.reason, "repeated_failure:edit (2x unchanged)");
        assert_eq!(g.interventions, 1);
    }

    #[test]
    fn max_identical_repeats_three_blocks_twice_then_stops() {
        let mut g = LoopGuard {
            max_identical_repeats: 3,
            ..Default::default()
        };
        let args = json!({"path": "app.py", "old": "bad", "new": "good"});
        assert_eq!(g.pre_check("edit", &args).action, Action::Allow);
        g.record("edit", &args, &fail());
        assert_eq!(g.pre_check("edit", &args).action, Action::Block);
        assert_eq!(g.interventions, 1);
        assert_eq!(g.pre_check("edit", &args).action, Action::Block);
        assert_eq!(g.interventions, 2);
        let stop = g.pre_check("edit", &args);
        assert_eq!(stop.action, Action::Stop);
        assert_eq!(stop.reason, "repeated_failure:edit (4x unchanged)");
        assert_eq!(g.interventions, 3);
    }

    #[test]
    fn successful_mutation_resets_block() {
        let mut g = LoopGuard::default();
        let args = json!({"path": "app.py", "old": "x", "new": "y"});
        g.record("edit", &args, &fail());
        assert_eq!(g.pre_check("edit", &args).action, Action::Block);
        assert_eq!(g.interventions, 1);
        let mut ok = ToolOutput::ok("wrote");
        ok.mutated = true;
        g.record("write", &json!({"path": "app.py", "content": "x"}), &ok);
        assert_eq!(g.pre_check("edit", &args).action, Action::Allow);
        // A new failure after mutation restarts the counter from 1 (blocks before stopping).
        g.record("edit", &args, &fail());
        assert_eq!(g.pre_check("edit", &args).action, Action::Block);
        assert_eq!(g.interventions, 2);
        assert_eq!(g.pre_check("edit", &args).action, Action::Stop);
        assert_eq!(g.interventions, 3);
    }

    #[test]
    fn search_streak_nudges_then_stops() {
        let mut g = LoopGuard::default();
        let actions: Vec<Action> = (0..5)
            .map(|i| {
                g.record(
                    "exec",
                    &json!({"cmd": format!("grep term{i} .")}),
                    &ToolOutput::empty(ErrorClass::EmptySearch, "exit 0\n(no output)"),
                )
                .action
            })
            .collect();
        assert_eq!(
            actions,
            [
                Action::Allow,
                Action::Allow,
                Action::Nudge,
                Action::Nudge,
                Action::Stop
            ]
        );
    }

    #[test]
    fn error_streak_stops() {
        let mut g = LoopGuard {
            max_consecutive_errors: 3,
            ..Default::default()
        };
        let e = ToolOutput::err(ErrorClass::ExecFail, "err");
        assert_eq!(
            g.record("exec", &json!({"cmd": "a"}), &e).action,
            Action::Allow
        );
        assert_eq!(
            g.record("exec", &json!({"cmd": "b"}), &e).action,
            Action::Allow
        );
        assert_eq!(
            g.record("exec", &json!({"cmd": "c"}), &e).action,
            Action::Stop
        );
    }
}
