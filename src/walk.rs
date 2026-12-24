//! Gitignore-aware, containment-checked workspace traversal.
//!
//! Uses ripgrep's `ignore` crate (the established implementation of gitignore
//! semantics) rather than a hand-rolled matcher.

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use ignore::WalkBuilder;

use crate::chatgpt::is_auth_file;
use crate::workspace::{IGNORED_DIRS, Workspace};

#[derive(Debug, Default, Clone)]
pub struct WalkStats {
    pub files: usize,
    pub skipped_links: usize,
    pub truncated: bool,
}

/// A regular file found by [`walk_files`]: the canonical path to read and the
/// workspace-relative display path of the entry that was found.
#[derive(Debug, Clone)]
pub struct FoundFile {
    pub real: PathBuf,
    pub rel: String,
}

/// Collect regular files under `base` (an already-resolved in-workspace path).
///
/// - `.gitignore`, `.ignore` and `.git/info/exclude` are honored (even outside
///   a git repository); hidden files are included.
/// - Directory symlinks are never followed (no cycles, no escapes).
/// - File symlinks are included only when their resolved target is a regular
///   file inside the workspace; `real` is then the target.
/// - FIFOs, sockets and devices are skipped.
/// - Stops at `max_files` or `deadline`, setting `stats.truncated`.
pub fn walk_files(
    ws: &Workspace,
    base: &std::path::Path,
    max_files: usize,
    deadline: Option<Instant>,
    stats: &mut WalkStats,
    mut visit: impl FnMut(FoundFile) -> bool,
) {
    walk_entries(ws, base, max_files, deadline, stats, |file, _| visit(file));
}

/// Also expose the directory entry for consumers that need its metadata.
/// For a symlink the entry describes the link, while `real` is its target.
pub(crate) fn walk_entries(
    ws: &Workspace,
    base: &std::path::Path,
    max_files: usize,
    deadline: Option<Instant>,
    stats: &mut WalkStats,
    mut visit: impl FnMut(FoundFile, &ignore::DirEntry) -> bool,
) {
    let walker = WalkBuilder::new(base)
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .ignore(true)
        .parents(base != ws.root())
        .require_git(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| {
            !(e.file_type().is_some_and(|t| t.is_dir())
                && IGNORED_DIRS.iter().any(|d| e.file_name() == *d))
        })
        .build();

    for entry in walker {
        if deadline.is_some_and(|d| Instant::now() > d) {
            stats.truncated = true;
            return;
        }
        let Ok(entry) = entry else { continue };
        let Some(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let real = if ft.is_symlink() {
            match fs::canonicalize(path) {
                Ok(t) if ws.contains(&t) && fs::metadata(&t).is_ok_and(|m| m.is_file()) => t,
                _ => {
                    stats.skipped_links += 1;
                    continue;
                }
            }
        } else if ft.is_file() {
            path.to_path_buf()
        } else {
            continue;
        };
        if !ws.contains(&real) || is_auth_file(&real) {
            continue;
        }
        let rel = ws.rel(path);
        stats.files += 1;
        if !visit(FoundFile { real, rel }, &entry) {
            return;
        }
        if stats.files >= max_files {
            stats.truncated = true;
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(ws: &Workspace, base: &std::path::Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stats = WalkStats::default();
        walk_files(ws, base, 1000, None, &mut stats, |f| {
            out.push(f.rel);
            true
        });
        out
    }

    #[test]
    fn honors_gitignore_and_builtin_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        let r = ws.root();
        fs::create_dir_all(r.join("src")).unwrap();
        fs::create_dir_all(r.join("build")).unwrap();
        fs::create_dir_all(r.join(".git")).unwrap();
        fs::write(r.join(".gitignore"), "build/\n*.log\n!keep.log\n").unwrap();
        fs::write(r.join("src/a.rs"), "a").unwrap();
        fs::write(r.join("build/out.rs"), "b").unwrap();
        fs::write(r.join("x.log"), "c").unwrap();
        fs::write(r.join("keep.log"), "d").unwrap();
        fs::write(r.join(".git/config"), "e").unwrap();
        let files = collect(&ws, r);
        assert_eq!(files, vec![".gitignore", "keep.log", "src/a.rs"]);
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinks_escaping_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "TOPSECRET").unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        let r = ws.root();
        fs::write(r.join("inside.txt"), "ok").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), r.join("leak.txt")).unwrap();
        std::os::unix::fs::symlink(outside.path(), r.join("leakdir")).unwrap();
        std::os::unix::fs::symlink(r.join("inside.txt"), r.join("alias.txt")).unwrap();
        let files = collect(&ws, r);
        assert_eq!(files, vec!["alias.txt", "inside.txt"]);
    }
}
