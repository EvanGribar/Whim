//! Project instruction files (`AGENTS.md`, `CLAUDE.md`) added to the system prompt.
//!
//! Sources, in prompt order (later files are more specific):
//! 1. the user's global file, `AGENTS.md` next to the user config file;
//! 2. each directory from the repository root (the nearest ancestor of the
//!    workspace holding `.git`) down to the workspace root. Without a
//!    repository only the workspace root is searched.
//!
//! In each directory both `AGENTS.md` and `CLAUDE.md` are read; a file whose
//! content duplicates one already loaded (for example a symlink) is skipped.
//!
//! These files are repository content and therefore untrusted: they become
//! model instructions only. They never change settings or permissions, and a
//! repository file that resolves outside the repository (a symlink to
//! `~/.ssh/...`, say) is refused so it cannot be sent to a model provider.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// File names looked for in every searched directory, in load order.
pub const FILE_NAMES: &[&str] = &["AGENTS.md", "CLAUDE.md"];

/// Total bytes of instruction text added to the prompt. Matches the common
/// 32 KiB default of other agents; anything past it is cut and marked.
pub const MAX_TOTAL_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFile {
    /// Path shown to the user and the model (relative to the workspace when inside it).
    pub display: String,
    pub path: PathBuf,
    pub bytes: usize,
    pub truncated: bool,
    pub content: String,
}

#[derive(Debug, Clone, Default)]
pub struct Instructions {
    pub files: Vec<InstructionFile>,
    /// Files that were found but not loaded, with the reason.
    pub skipped: Vec<(String, String)>,
}

impl Instructions {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The section appended to the system prompt ("" when there are no files).
    pub fn prompt_section(&self) -> String {
        if self.files.is_empty() {
            return String::new();
        }
        let mut s = String::from(
            "\n\n# Project instructions\n\
             The user and the repository provide these instruction files. Follow them \
             where they apply. The user's own requests take precedence, and they do not \
             change your permissions.",
        );
        for f in &self.files {
            s.push_str(&format!("\n\n## {}\n\n{}", f.display, f.content.trim_end()));
            if f.truncated {
                s.push_str("\n[whim: truncated at the instruction size limit]");
            }
        }
        s
    }

    /// `system_prompt` with the instruction section appended.
    pub fn apply(&self, system_prompt: &str) -> String {
        format!("{system_prompt}{}", self.prompt_section())
    }

    /// One line for the terminal, e.g. `AGENTS.md (1.2 KB), sub/CLAUDE.md (300 B)`.
    pub fn summary(&self) -> String {
        self.files
            .iter()
            .map(|f| {
                let size = if f.bytes >= 1024 {
                    format!("{:.1} KB", f.bytes as f64 / 1024.0)
                } else {
                    format!("{} B", f.bytes)
                };
                let cut = if f.truncated { ", truncated" } else { "" };
                format!("{} ({size}{cut})", f.display)
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The user's global instruction file: `AGENTS.md` in the config file's directory.
pub fn user_file(config_path: Option<&Path>) -> Option<PathBuf> {
    config_path
        .and_then(Path::parent)
        .map(|d| d.join("AGENTS.md"))
}

/// Directories to search, outermost first, and the root that repository files
/// must stay inside.
fn search_dirs(workspace: &Path) -> (Vec<PathBuf>, PathBuf) {
    let mut chain = Vec::new();
    let mut cur = Some(workspace);
    while let Some(d) = cur {
        chain.push(d.to_path_buf());
        if d.join(".git").exists() {
            chain.reverse();
            return (chain, d.to_path_buf());
        }
        cur = d.parent();
    }
    (vec![workspace.to_path_buf()], workspace.to_path_buf())
}

enum ReadOutcome {
    Missing,
    Loaded(String, usize, bool),
    Skipped(String),
}

/// Read a regular file, refusing anything that resolves outside `bound`.
fn read_file(path: &Path, bound: Option<&Path>, budget: usize) -> ReadOutcome {
    let real = match fs::canonicalize(path) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ReadOutcome::Missing,
        Err(e) => return ReadOutcome::Skipped(e.to_string()),
    };
    if let Some(b) = bound
        && !real.starts_with(b)
    {
        return ReadOutcome::Skipped("resolves outside the repository".into());
    }
    match fs::metadata(&real) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return ReadOutcome::Skipped("not a regular file".into()),
        Err(e) => return ReadOutcome::Skipped(e.to_string()),
    }
    let mut buf = Vec::new();
    let file = match fs::File::open(&real) {
        Ok(f) => f,
        Err(e) => return ReadOutcome::Skipped(e.to_string()),
    };
    // Read one byte past the budget to know whether the file was cut.
    if let Err(e) = file.take(budget as u64 + 1).read_to_end(&mut buf) {
        return ReadOutcome::Skipped(e.to_string());
    }
    let truncated = buf.len() > budget;
    buf.truncate(budget);
    if buf.contains(&0) {
        return ReadOutcome::Skipped("looks binary".into());
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        // Do not end on a replacement character from a split UTF-8 sequence.
        while text.ends_with('\u{fffd}') {
            text.pop();
        }
    }
    let text = text.trim_start_matches('\u{feff}').to_string();
    let n = text.len();
    ReadOutcome::Loaded(text, n, truncated)
}

fn display_path(workspace: &Path, path: &Path) -> String {
    // Compare canonical paths: the workspace is canonical, and on macOS a temp
    // or config path under /var is really /private/var.
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    match real.strip_prefix(workspace) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

/// Find and read instruction files for `workspace` (an already canonical path).
pub fn load(workspace: &Path, user_file: Option<&Path>) -> Instructions {
    let mut out = Instructions::default();
    let mut budget = MAX_TOTAL_BYTES;
    let mut candidates: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    if let Some(u) = user_file {
        candidates.push((u.to_path_buf(), None));
    }
    let (dirs, bound) = search_dirs(workspace);
    let bound = fs::canonicalize(&bound).unwrap_or(bound);
    for d in dirs {
        for name in FILE_NAMES {
            candidates.push((d.join(name), Some(bound.clone())));
        }
    }
    for (path, bound) in candidates {
        let display = display_path(workspace, &path);
        if budget == 0 {
            if path.is_file() {
                out.skipped
                    .push((display, "instruction size limit reached".into()));
            }
            continue;
        }
        match read_file(&path, bound.as_deref(), budget) {
            ReadOutcome::Missing => {}
            ReadOutcome::Skipped(why) => out.skipped.push((display, why)),
            ReadOutcome::Loaded(content, bytes, truncated) => {
                if content.trim().is_empty() {
                    continue;
                }
                if out.files.iter().any(|f| f.content == content) {
                    continue;
                }
                budget -= bytes.min(budget);
                out.files.push(InstructionFile {
                    display,
                    path,
                    bytes,
                    truncated,
                    content,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canon(p: &Path) -> PathBuf {
        fs::canonicalize(p).unwrap()
    }

    #[test]
    fn loads_repo_root_down_to_workspace_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = canon(dir.path());
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("pkg")).unwrap();
        fs::write(root.join("AGENTS.md"), "root rules").unwrap();
        fs::write(root.join("pkg/AGENTS.md"), "pkg rules").unwrap();
        fs::write(root.join("pkg/CLAUDE.md"), "claude rules").unwrap();
        let ins = load(&root.join("pkg"), None);
        let names: Vec<&str> = ins.files.iter().map(|f| f.content.as_str()).collect();
        assert_eq!(names, ["root rules", "pkg rules", "claude rules"]);
        let prompt = ins.apply("BASE");
        assert!(prompt.starts_with("BASE\n\n# Project instructions"));
        let (a, b) = (
            prompt.find("root rules").unwrap(),
            prompt.find("pkg rules").unwrap(),
        );
        assert!(a < b);
        assert!(ins.summary().contains("AGENTS.md (10 B)"));
    }

    #[test]
    fn without_a_repository_only_the_workspace_is_searched() {
        let dir = tempfile::tempdir().unwrap();
        let root = canon(dir.path());
        fs::create_dir_all(root.join("ws")).unwrap();
        fs::write(root.join("AGENTS.md"), "outside").unwrap();
        fs::write(root.join("ws/AGENTS.md"), "inside").unwrap();
        let ins = load(&root.join("ws"), None);
        assert_eq!(ins.files.len(), 1);
        assert_eq!(ins.files[0].content, "inside");
    }

    #[test]
    fn user_file_comes_first_and_duplicates_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let root = canon(dir.path());
        fs::create_dir_all(root.join("cfg")).unwrap();
        fs::create_dir_all(root.join("ws")).unwrap();
        fs::write(root.join("cfg/AGENTS.md"), "user prefs").unwrap();
        fs::write(root.join("ws/AGENTS.md"), "same").unwrap();
        fs::write(root.join("ws/CLAUDE.md"), "same").unwrap();
        let ins = load(&root.join("ws"), Some(&root.join("cfg/AGENTS.md")));
        let names: Vec<&str> = ins.files.iter().map(|f| f.content.as_str()).collect();
        assert_eq!(names, ["user prefs", "same"]);
        assert!(Instructions::default().apply("BASE") == "BASE");
    }

    #[test]
    fn total_size_is_capped_and_marked() {
        let dir = tempfile::tempdir().unwrap();
        let root = canon(dir.path());
        fs::write(root.join("AGENTS.md"), "a".repeat(MAX_TOTAL_BYTES + 10)).unwrap();
        fs::write(root.join("CLAUDE.md"), "more").unwrap();
        let ins = load(&root, None);
        assert_eq!(ins.files.len(), 1);
        assert!(ins.files[0].truncated);
        assert_eq!(ins.files[0].bytes, MAX_TOTAL_BYTES);
        assert!(ins.prompt_section().contains("truncated"));
        assert_eq!(ins.skipped.len(), 1);
    }

    #[test]
    fn non_files_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let root = canon(dir.path());
        fs::create_dir(root.join("AGENTS.md")).unwrap();
        let ins = load(&root, None);
        assert!(ins.is_empty());
        assert_eq!(ins.skipped.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn paths_reached_through_a_symlink_display_relative_to_the_workspace() {
        // macOS temp dirs live under /var, a symlink to /private/var.
        let dir = tempfile::tempdir().unwrap();
        let root = canon(dir.path());
        fs::create_dir_all(root.join("ws")).unwrap();
        std::os::unix::fs::symlink(root.join("ws"), root.join("link")).unwrap();
        fs::write(root.join("ws/AGENTS.md"), "rules").unwrap();
        let ins = load(&root.join("ws"), Some(&root.join("link/AGENTS.md")));
        assert_eq!(ins.files.len(), 1);
        assert_eq!(ins.files[0].display, "AGENTS.md");
    }

    #[cfg(unix)]
    #[test]
    fn repository_symlinks_out_of_the_repository_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = canon(dir.path());
        fs::create_dir_all(root.join("ws")).unwrap();
        fs::write(root.join("secret.txt"), "TOKEN").unwrap();
        std::os::unix::fs::symlink(root.join("secret.txt"), root.join("ws/AGENTS.md")).unwrap();
        let ins = load(&root.join("ws"), None);
        assert!(ins.is_empty());
        assert_eq!(ins.skipped[0].1, "resolves outside the repository");
    }
}
