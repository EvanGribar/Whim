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
//! `deny` refuses. `ask` without an approver behaves like `deny`. The default
//! policy allows workspace writes and denies shell execution, because nothing
//! in Whim isolates a shell command from the rest of the machine.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;

use serde_json::Value;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Deny,
    Once,
    /// Allow identical requests for the rest of the session
    /// (same exact command for exec; all writes for write).
    Always,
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
        match self.mode(cap, tool) {
            Mode::Allow => Ok(()),
            Mode::Deny => Err(format!("{cap} is disabled by policy ({cap}=deny)")),
            Mode::Ask => {
                let key = Self::key(cap, tool, args);
                if self.remembered.contains(&key) {
                    return Ok(());
                }
                let Some(approver) = self.approver.as_mut() else {
                    return Err(format!(
                        "{cap} requires approval and no interactive approver is available"
                    ));
                };
                match approver(cap, tool, args) {
                    Approval::Deny => Err(format!("{cap} request declined by the user")),
                    Approval::Once => Ok(()),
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
