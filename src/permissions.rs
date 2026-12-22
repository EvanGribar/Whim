//! Explicit permission policy for side-effecting tools.
//!
//! Capabilities:
//! - `write`: `write` / `edit` (workspace-contained file changes)
//! - `exec`:  `exec` (arbitrary shell commands with the user's privileges)
//! - `mcp`:   tools provided by MCP servers (`mcp__<server>__<tool>`). Their
//!   effects are whatever the server does, so they default to `ask`; the mode
//!   can be set per server. Remembered approvals are per tool.
//!
//! Modes: `allow` runs without asking, `ask` calls the interactive approver,
//! `deny` refuses. For `exec`, prefix rules ([`CommandRules`]) let chosen
//! commands skip the question, or refuse them in every mode. `ask` without an approver behaves like `deny`. The default
//! policy allows workspace writes and denies shell execution, because nothing
//! in Whim isolates a shell command from the rest of the machine.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;

use crate::command_rules::CommandRules;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Capability {
    Write,
    Exec,
    Mcp,
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Capability::Write => "write",
            Capability::Exec => "exec",
            Capability::Mcp => "mcp",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Allow,
    Ask,
    Deny,
}

impl FromStr for Mode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "allow" => Ok(Mode::Allow),
            "ask" => Ok(Mode::Ask),
            "deny" => Ok(Mode::Deny),
            other => Err(format!(
                "invalid permission mode {other:?} (expected allow|ask|deny)"
            )),
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Mode::Allow => "allow",
            Mode::Ask => "ask",
            Mode::Deny => "deny",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    Deny,
    /// Refuse, and tell the model why or what to do instead.
    DenyWith(String),
    Once,
    /// Allow identical requests for the rest of the session
    /// (same exact command for exec; all writes for write).
    Always,
    /// Allow this request and, from now on, commands covered by these prefix
    /// rules (exec only).
    AlwaysRules(Vec<Vec<String>>),
}

pub type Approver = Box<dyn FnMut(Capability, &str, &Value) -> Approval + Send>;

pub struct PermissionPolicy {
    pub exec: Mode,
    pub write: Mode,
    /// Mode for MCP tools whose server has no entry in `mcp_servers`.
    pub mcp: Mode,
    /// Per-server MCP modes, keyed by configured server name.
    pub mcp_servers: HashMap<String, Mode>,
    pub approver: Option<Approver>,
    /// Shared with the approver, so it can offer rules that aren't set yet.
    rules: Arc<Mutex<CommandRules>>,
    remembered: HashSet<(Capability, String)>,
}

impl Default for PermissionPolicy {
    fn default() -> Self {
        Self::new(Mode::Deny, Mode::Allow)
    }
}

impl fmt::Debug for PermissionPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PermissionPolicy")
            .field("exec", &self.exec)
            .field("write", &self.write)
            .field("mcp", &self.mcp)
            .field("mcp_servers", &self.mcp_servers)
            .finish()
    }
}

impl PermissionPolicy {
    pub fn new(exec: Mode, write: Mode) -> Self {
        Self {
            exec,
            write,
            mcp: Mode::Ask,
            mcp_servers: HashMap::new(),
            approver: None,
            rules: Arc::default(),
            remembered: HashSet::new(),
        }
    }

    pub fn allow_all() -> Self {
        Self {
            mcp: Mode::Allow,
            ..Self::new(Mode::Allow, Mode::Allow)
        }
    }

    pub fn with_approver(mut self, approver: Approver) -> Self {
        self.approver = Some(approver);
        self
    }

    pub fn with_rules(self, rules: CommandRules) -> Self {
        *self.rules() = rules;
        self
    }

    pub fn rules(&self) -> MutexGuard<'_, CommandRules> {
        self.rules.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn shared_rules(&self) -> Arc<Mutex<CommandRules>> {
        self.rules.clone()
    }

    fn mode(&self, cap: Capability, tool: &str) -> Mode {
        match cap {
            Capability::Exec => self.exec,
            Capability::Write => self.write,
            Capability::Mcp => mcp_server_of(tool)
                .and_then(|s| self.mcp_servers.get(s).copied())
                .unwrap_or(self.mcp),
        }
    }

    fn key(cap: Capability, tool: &str, args: &Value) -> (Capability, String) {
        match cap {
            Capability::Mcp => (cap, tool.to_string()),
            Capability::Exec => (
                cap,
                args.get("cmd")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ),
            Capability::Write => (cap, "*".to_string()),
        }
    }

    /// Ok(()) when allowed, Err(reason) otherwise.
    pub fn check(&mut self, cap: Capability, tool: &str, args: &Value) -> Result<(), String> {
        let cmd = (cap == Capability::Exec)
            .then(|| args.get("cmd").and_then(Value::as_str))
            .flatten();
        if let Some(rule) = cmd.and_then(|c| self.rules().denied(c)) {
            return Err(format!("commands matching `{rule}` are denied by policy"));
        }
        match self.mode(cap, tool) {
            Mode::Allow => Ok(()),
            Mode::Deny => Err(format!("{cap} is disabled by policy ({cap}=deny)")),
            Mode::Ask => {
                let key = Self::key(cap, tool, args);
                if self.remembered.contains(&key) || cmd.is_some_and(|c| self.rules().allowed(c)) {
                    return Ok(());
                }
                let allowed = match cap {
                    Capability::Exec => self.rules().allow_rules(),
                    _ => Vec::new(),
                };
                let Some(approver) = self.approver.as_mut() else {
                    let mut why =
                        format!("{cap} requires approval and no interactive approver is available");
                    if !allowed.is_empty() {
                        why.push_str(&format!(
                            ". Only plain commands starting with these may run: {}",
                            allowed.join(", ")
                        ));
                    }
                    return Err(why);
                };
                match approver(cap, tool, args) {
                    Approval::Deny => Err(format!("{cap} request declined by the user")),
                    Approval::DenyWith(why) => Err(format!(
                        "{cap} request declined by the user, who said: {why}"
                    )),
                    Approval::Once => Ok(()),
                    Approval::AlwaysRules(new) => {
                        if cap == Capability::Exec {
                            let mut rules = self.rules();
                            new.into_iter().for_each(|r| rules.add_allow(r));
                        }
                        Ok(())
                    }
                    Approval::Always => {
                        self.remembered.insert(key);
                        Ok(())
                    }
                }
            }
        }
    }
}

/// The server part of an MCP tool name (`mcp__<server>__<tool>`).
pub fn mcp_server_of(tool: &str) -> Option<&str> {
    tool.strip_prefix("mcp__")?
        .split_once("__")
        .map(|(server, _)| server)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn default_denies_exec_allows_write() {
        let mut p = PermissionPolicy::default();
        assert!(
            p.check(Capability::Exec, "exec", &json!({"cmd": "ls"}))
                .is_err()
        );
        assert!(p.check(Capability::Write, "write", &json!({})).is_ok());
    }

    #[test]
    fn ask_without_approver_denies() {
        let mut p = PermissionPolicy::new(Mode::Ask, Mode::Allow);
        assert!(
            p.check(Capability::Exec, "exec", &json!({"cmd": "ls"}))
                .is_err()
        );
    }

    #[test]
    fn always_is_remembered_per_exact_command() {
        let calls = Arc::new(Mutex::new(0));
        let c2 = calls.clone();
        let mut p = PermissionPolicy::new(Mode::Ask, Mode::Allow).with_approver(Box::new(
            move |_, _, _| {
                *c2.lock().unwrap() += 1;
                Approval::Always
            },
        ));
        assert!(
            p.check(Capability::Exec, "exec", &json!({"cmd": "cargo test"}))
                .is_ok()
        );
        assert!(
            p.check(Capability::Exec, "exec", &json!({"cmd": "cargo test"}))
                .is_ok()
        );
        assert_eq!(*calls.lock().unwrap(), 1);
        assert!(
            p.check(
                Capability::Exec,
                "exec",
                &json!({"cmd": "cargo test; rm -rf ~"})
            )
            .is_ok()
        );
        assert_eq!(
            *calls.lock().unwrap(),
            2,
            "a different command must be asked again"
        );
    }

    #[test]
    fn rules_skip_the_question_and_deny_wins_in_every_mode() {
        let cmd = |c: &str| json!({"cmd": c});
        let rules = CommandRules::new(&["cargo", "git status"], &["cargo publish"]).unwrap();
        let mut p = PermissionPolicy::new(Mode::Ask, Mode::Allow).with_rules(rules.clone());
        let mut check = |c: &str| p.check(Capability::Exec, "exec", &cmd(c));
        assert!(check("cargo test").is_ok());
        assert!(
            check("cargo publish")
                .unwrap_err()
                .contains("denied by policy")
        );
        let e = check("ls").unwrap_err();
        assert!(
            e.contains("git status"),
            "the model learns what may run: {e}"
        );

        let mut p = PermissionPolicy::new(Mode::Allow, Mode::Allow).with_rules(rules.clone());
        assert!(p.check(Capability::Exec, "exec", &cmd("ls")).is_ok());
        assert!(
            p.check(Capability::Exec, "exec", &cmd("cargo publish"))
                .is_err()
        );

        // exec=deny is not loosened by allow rules.
        let mut p = PermissionPolicy::new(Mode::Deny, Mode::Allow).with_rules(rules);
        assert!(
            p.check(Capability::Exec, "exec", &cmd("cargo test"))
                .is_err()
        );
    }

    #[test]
    fn approving_a_prefix_covers_later_commands_only_with_that_prefix() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let a2 = asked.clone();
        let mut p = PermissionPolicy::new(Mode::Ask, Mode::Allow);
        let rules = p.shared_rules();
        p = p.with_approver(Box::new(move |_, _, args| {
            let c = args["cmd"].as_str().unwrap();
            a2.lock().unwrap().push(c.to_string());
            match rules.lock().unwrap().suggestions(c) {
                Some(r) => Approval::AlwaysRules(r),
                None => Approval::DenyWith("use the Makefile".into()),
            }
        }));
        let mut check = |c: &str| p.check(Capability::Exec, "exec", &json!({"cmd": c}));
        assert!(check("cargo test --lib").is_ok());
        assert!(check("cargo test --doc 2>&1 | tail -5").is_ok());
        let e = check("cargo test; rm -rf x").unwrap_err();
        assert!(e.contains("use the Makefile"), "{e}");
        assert_eq!(asked.lock().unwrap().len(), 2);
    }

    #[test]
    fn mcp_modes_are_per_server_and_approvals_per_tool() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let c2 = calls.clone();
        let mut p = PermissionPolicy::default().with_approver(Box::new(move |cap, tool, _| {
            c2.lock().unwrap().push((cap, tool.to_string()));
            Approval::Always
        }));
        p.mcp_servers.insert("docs".into(), Mode::Allow);
        p.mcp_servers.insert("prod".into(), Mode::Deny);
        let a = json!({});
        assert!(p.check(Capability::Mcp, "mcp__docs__search", &a).is_ok());
        assert!(p.check(Capability::Mcp, "mcp__prod__drop", &a).is_err());
        // Unlisted server: default `ask`, remembered per tool.
        assert!(p.check(Capability::Mcp, "mcp__gh__list", &a).is_ok());
        assert!(
            p.check(Capability::Mcp, "mcp__gh__list", &json!({"x": 1}))
                .is_ok()
        );
        assert!(p.check(Capability::Mcp, "mcp__gh__delete", &a).is_ok());
        let seen: Vec<String> = calls
            .lock()
            .unwrap()
            .iter()
            .map(|(_, t)| t.clone())
            .collect();
        assert_eq!(seen, vec!["mcp__gh__list", "mcp__gh__delete"]);
        assert_eq!(mcp_server_of("mcp__a_b__c__d"), Some("a_b"));
        assert_eq!(mcp_server_of("read"), None);
    }
}
