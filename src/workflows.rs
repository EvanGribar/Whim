//! Explicit workflows. Nothing here runs during ordinary agent startup.
use crate::{events, process::filtered_env, redact::Redactor, text};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(crate) fn skill(config: Option<&Path>, name: &str, task: &str) -> Result<String, String> {
    if !crate::agent::valid_session_id(name) {
        return Err("invalid skill name".into());
    }
    let root = config
        .and_then(Path::parent)
        .ok_or("no user config location")?
        .join("skills")
        .canonicalize()
        .map_err(|e| format!("cannot open user skills directory: {e}"))?;
    let path = root
        .join(name)
        .join("SKILL.md")
        .canonicalize()
        .map_err(|e| format!("skill {name}: {e}"))?;
    if !path.starts_with(root) || !path.is_file() {
        return Err("skill outside user skills directory or not a file".into());
    }
    let mut instructions = String::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(16385).read_to_string(&mut instructions))
        .map_err(|e| e.to_string())?;
    if instructions.trim().is_empty() || instructions.len() > 16384 {
        return Err("skill must contain 1 to 16384 bytes of text".into());
    }
    Ok(format!(
        "Use skill {name} for this task.\n{}\n\nTask\n{task}",
        Redactor::from_env([]).text(&instructions)
    ))
}

pub(crate) fn route<'a>(
    choice: &str,
    task: &str,
    fast: &'a str,
    strong: &'a str,
) -> Result<&'a str, String> {
    let simple = task.len() <= 240
        && task.split_whitespace().next().is_some_and(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "list" | "find" | "locate" | "summarize" | "explain" | "describe"
            )
        });
    match choice {
        "strong" => Ok(strong),
        "auto" if !simple => Ok(strong),
        "fast" | "auto" if !fast.trim().is_empty() => Ok(fast),
        "fast" | "auto" => Err("set WHIM_FAST_MODEL for the selected provider".into()),
        _ => Err("--route expects fast, strong or auto".into()),
    }
}

/// A worktree isolates tracked files, not processes, credentials or the Git object store.
pub(crate) fn worktree(root: &Path, name: &str) -> Result<PathBuf, String> {
    if !crate::agent::valid_session_id(name) {
        return Err(
            "use 1-64 letters, digits, underscores or hyphens for the worktree name".into(),
        );
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if !root.join(".git").exists() {
        return Err("run at a Git repository root".into());
    }
    let parent = root.parent().ok_or("no parent directory")?;
    let dir = parent.join(format!(
        "{}-whim-{name}",
        root.file_name().unwrap_or_default().to_string_lossy()
    ));
    if dir.symlink_metadata().is_ok() {
        return Err("worktree destination already exists".into());
    }
    let hooks = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut git = Command::new("git");
    git.current_dir(&root)
        .env_clear()
        .envs(
            filtered_env()
                .into_iter()
                .filter(|(k, _)| !k.to_ascii_uppercase().starts_with("GIT_")),
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    let output = git
        .arg("-c")
        .arg(format!("core.hooksPath={}", hooks.path().display()))
        .args(["worktree", "add", "-b", &format!("whim/{name}")])
        // Git for Windows cannot create a worktree using a verbatim path.
        .arg(Path::new("..").join(dir.file_name().unwrap()))
        .arg("HEAD")
        .output()
        .map_err(|e| format!("git worktree: {e}"))?;
    if !output.status.success() {
        return Err(text::printable(&String::from_utf8_lossy(&output.stderr)).into_owned());
    }
    Ok(dir)
}

#[derive(Default, serde::Serialize)]
struct Usage {
    calls: u64,
    failures: u64,
    output_bytes: u64,
    repeated_reads: u64,
    observed_ms: u64,
}

/// Offline only. Do not echo arguments, output or reasoning into this report.
pub(crate) fn profile(log: &[Value]) -> Value {
    let mut usage: BTreeMap<&str, Usage> = BTreeMap::new();
    let mut starts = HashMap::new();
    let mut reads = HashSet::new();
    let mut peak = 0;
    for ev in log {
        let ts = ev["ts"].as_f64().unwrap_or_default();
        let tool = ev["tool"].as_str().unwrap_or("?");
        let key = (ev["call_id"].as_str(), tool);
        match ev["type"].as_str().unwrap_or_default() {
            "task" => {
                reads.clear();
                starts.clear();
            }
            "llm_response" => peak = peak.max(ev["prompt_tokens"].as_u64().unwrap_or_default()),
            "tool_start" => {
                let row = usage.entry(tool).or_default();
                row.calls += 1;
                starts.insert(key, ts);
                if matches!(tool, "read" | "read_obs")
                    && !reads.insert((tool, ev["args"].to_string()))
                {
                    row.repeated_reads += 1;
                }
                if matches!(
                    tool,
                    "exec" | "edit" | "write" | "job" | "navigate" | "load_tools"
                ) || tool.starts_with("mcp__")
                {
                    reads.clear();
                }
            }
            "tool_result" => {
                let row = usage.entry(tool).or_default();
                if let Some(start) = starts.remove(&key) {
                    row.observed_ms += ((ts - start).max(0.0) * 1000.0).round() as u64;
                }
                row.failures += u64::from(ev["ok"] == false);
                row.output_bytes += ev["bytes"].as_u64().unwrap_or_default();
            }
            _ => {}
        }
    }
    json!({"session":events::summarize(log),"peak_prompt_tokens":peak,"tools":usage})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_resets_after_write() {
        let read = json!({"type":"tool_start","tool":"read","args":{"path":"secret.rs"}});
        let p = profile(&[
            read.clone(),
            read.clone(),
            json!({"type":"tool_start","tool":"edit"}),
            read,
        ]);
        assert_eq!(p["tools"]["read"]["repeated_reads"], 1);
        assert!(!p.to_string().contains("secret.rs"));
    }
    #[test]
    fn skill_is_bounded_and_confined_to_user_directory() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let path = dir.path().join("skills/example");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("SKILL.md"), "x".repeat(16385)).unwrap();
        assert!(skill(Some(&config), "example", "task").is_err());
        assert!(skill(Some(&config), "../example", "task").is_err());
    }
    #[test]
    fn explicit_routing() {
        assert_eq!(route("auto", "find foo", "a", "b").unwrap(), "a");
        assert_eq!(route("auto", "fix errors", "a", "b").unwrap(), "b");
        assert!(route("fast", "x", "", "b").is_err());
    }
}
