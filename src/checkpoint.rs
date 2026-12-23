//! Per-task checkpoints of files changed by Whim's own `edit` and `write` tools,
//! so a task's file changes can be undone.
//!
//! Before the first `edit`/`write` of a path in a task, the file's original
//! bytes (or the fact that it did not exist) are saved. After each successful
//! write, a hash of what Whim wrote is recorded. Undo restores the originals of
//! the most recent task that changed files, newest first, but refuses (unless
//! forced) when a file has changed since Whim last wrote it, so edits made by
//! the user or by a shell command are never silently overwritten.
//!
//! Shell commands are not tracked: files they change are not restored. Undo
//! reports how many commands ran during the task so this is visible.
//!
//! With a session directory, checkpoints live in `checkpoints/<n>/`
//! (`manifest.json` plus one file per saved original) and survive resume;
//! without one they are kept in memory.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fileio;
use crate::workspace::{Workspace, open_regular_nofollow};

/// Largest original saved for undo. Matches the edit/write size limit, which
/// means anything Whim can change can also be restored.
pub const MAX_ORIGINAL_BYTES: u64 = 8 * 1024 * 1024;

/// Largest checkpoint manifest loaded from disk.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// True when `name` is a single safe filename with no separators or traversal.
fn is_safe_blob_name(name: &str) -> bool {
    if name.is_empty() || name.contains('\0') || name.contains('/') || name.contains('\\') {
        return false;
    }
    let mut comps = Path::new(name).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(part)), None) if part == name
    )
}

/// FNV-1a: a stable content hash (unlike `DefaultHasher`, it does not change
/// between Rust versions, so hashes survive an upgrade between save and undo).
fn content_hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Current state of a file: `None` if it does not exist (or is not a regular file).
fn current_hash(path: &Path) -> Option<u64> {
    let mut data = Vec::new();
    open_regular_nofollow(path)
        .ok()?
        .take(MAX_ORIGINAL_BYTES + 1)
        .read_to_end(&mut data)
        .ok()?;
    Some(content_hash(&data))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    /// Workspace-relative path (forward slashes).
    pub path: String,
    /// Whether the file existed before the task first changed it.
    pub existed: bool,
    /// Name of the saved original inside the checkpoint directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    /// Hash of the content Whim last wrote.
    pub written_hash: Option<u64>,
    #[serde(skip)]
    original: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Checkpoint {
    pub id: u32,
    /// First line of the task that made the changes.
    pub task: String,
    pub files: Vec<FileEntry>,
    /// Shell commands that ran during the task (their changes are not tracked).
    pub commands: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoReport {
    pub task: String,
    pub restored: Vec<String>,
    pub removed: Vec<String>,
    pub commands: u32,
    /// Non-fatal errors from bookkeeping or cleanup after workspace files were changed.
    pub warnings: Vec<String>,
}

impl UndoReport {
    /// A note for the model so it does not assume the undone changes still exist.
    pub fn model_note(&self) -> String {
        let mut files: Vec<&str> = self.restored.iter().map(String::as_str).collect();
        files.extend(self.removed.iter().map(String::as_str));
        format!(
            "[whim] The user undid the file changes from the earlier task \"{}\". These files are back to their state before that task: {}. Re-read files before relying on earlier edits.",
            self.task,
            files.join(", ")
        )
    }
}

#[derive(Debug, Default)]
pub struct Checkpoints {
    dir: Option<PathBuf>,
    done: Vec<Checkpoint>,
    current: Option<Checkpoint>,
    next_id: u32,
}

const NEXT_ID_FILE: &str = "next_id";

fn read_next_id(dir: &Path) -> Option<u32> {
    let mut file = open_regular_nofollow(&dir.join(NEXT_ID_FILE)).ok()?;
    let raw = fileio::read_limited(&mut file, 64).ok()?;
    std::str::from_utf8(&raw).ok()?.trim().parse::<u32>().ok()
}

fn read_manifest(path: &Path) -> Option<Checkpoint> {
    let mut file = open_regular_nofollow(path).ok()?;
    let raw = fileio::read_limited(&mut file, MAX_MANIFEST_BYTES).ok()?;
    let cp = serde_json::from_slice::<Checkpoint>(&raw).ok()?;
    if cp
        .files
        .iter()
        .all(|f| f.blob.as_deref().is_none_or(is_safe_blob_name))
    {
        Some(cp)
    } else {
        None
    }
}

fn load_dir(dir: &Path) -> Option<(Vec<Checkpoint>, Option<u32>)> {
    let rd = fs::read_dir(dir).ok()?;
    let mut done = Vec::new();
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        if let Some(cp) = read_manifest(&e.path().join("manifest.json"))
            && e.file_name().to_string_lossy() == cp.id.to_string()
            && !cp.files.is_empty()
        {
            done.push(cp);
        }
    }
    done.sort_by_key(|c| c.id);
    Some((done, read_next_id(dir)))
}

impl Checkpoints {
    /// Checkpoints stored under `dir` (created on first use), loading any saved ones.
    pub fn open(dir: Option<PathBuf>) -> Self {
        let mut cps = Self {
            dir,
            ..Self::default()
        };
        let mut stored_next = None;
        if let Some(d) = &cps.dir
            && let Some((done, next)) = load_dir(d)
        {
            cps.done = done;
            stored_next = next;
        }
        cps.next_id = cps
            .done
            .last()
            .map_or(1, |c| c.id.saturating_add(1))
            .max(stored_next.unwrap_or(1));
        cps
    }

    fn reload_from_disk(&mut self) {
        let Some(d) = &self.dir else {
            return;
        };
        let Some((done, stored_next)) = load_dir(d) else {
            return;
        };
        self.done = done;
        self.next_id = self
            .next_id
            .max(stored_next.unwrap_or(1))
            .max(self.done.last().map_or(1, |c| c.id.saturating_add(1)));
    }

    fn save_next_id(&self, ws: &Workspace) -> Result<(), String> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        fileio::atomic_write_private(
            ws,
            &dir.join(NEXT_ID_FILE),
            self.next_id.to_string().as_bytes(),
        )
        .map_err(|e| format!("cannot save checkpoint sequence: {e}"))
    }

    /// Checkpoints that can be undone, oldest first.
    pub fn list(&self) -> Vec<&Checkpoint> {
        self.done
            .iter()
            .chain(self.current.iter().filter(|c| !c.files.is_empty()))
            .collect()
    }

    /// Start recording a new task. The previous task's checkpoint is kept if it changed files.
    pub fn begin(&mut self, task: &str) {
        self.finish();
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.current = Some(Checkpoint {
            id,
            task: crate::text::clip(task.lines().next().unwrap_or("").trim(), 80),
            files: Vec::new(),
            commands: 0,
        });
    }

    fn finish(&mut self) {
        if let Some(cp) = self.current.take()
            && !cp.files.is_empty()
        {
            self.done.push(cp);
        }
    }

    fn cp_dir(&self, id: u32) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(id.to_string()))
    }

    fn save_manifest(&self, ws: &Workspace, cp: &Checkpoint) {
        let Some(dir) = self.cp_dir(cp.id) else {
            return;
        };
        if let Ok(data) = serde_json::to_vec_pretty(cp) {
            let _ = fileio::atomic_write_private(ws, &dir.join("manifest.json"), &data);
        }
        let _ = self.save_next_id(ws);
    }

    /// Save `real`'s original content before Whim's first change to it in this task.
    /// Returns an error message when the original cannot be saved; the caller
    /// should then not make the change.
    pub fn before_write(&mut self, ws: &Workspace, real: &Path) -> Result<(), String> {
        let rel = ws.rel(real);
        let Some(cp) = self.current.as_ref() else {
            return Ok(());
        };
        if cp.files.iter().any(|f| f.path == rel) {
            return Ok(());
        }
        let (existed, original) = match fs::symlink_metadata(real) {
            Ok(m) if m.is_file() => {
                if m.len() > MAX_ORIGINAL_BYTES {
                    return Err(format!("{rel} is too large to checkpoint for undo"));
                }
                let mut file = open_regular_nofollow(real)
                    .map_err(|e| format!("cannot checkpoint {rel}: {e}"))?;
                let data = fileio::read_limited(&mut file, MAX_ORIGINAL_BYTES)
                    .map_err(|e| format!("cannot checkpoint {rel}: {e}"))?;
                (true, Some(data))
            }
            // Directories and other non-files are refused by the tools themselves.
            Ok(_) => return Ok(()),
            Err(_) => (false, None),
        };
        let index = cp.files.len();
        let cp_dir = self.cp_dir(cp.id);
        let mut entry = FileEntry {
            path: rel,
            existed,
            blob: None,
            written_hash: None,
            original: None,
        };
        match (original, cp_dir) {
            (Some(data), Some(dir)) => {
                let name = format!("{index}-{}.orig", fastrand::u32(..));
                fileio::atomic_write_private(ws, &dir.join(&name), &data)
                    .map_err(|e| format!("cannot checkpoint {}: {e}", entry.path))?;
                let _ = self.save_next_id(ws);
                entry.blob = Some(name);
            }
            (Some(data), None) => entry.original = Some(data),
            (None, _) => {}
        }
        let cp = self.current.as_mut().expect("checked above");
        cp.files.push(entry);
        Ok(())
    }

    /// Record what Whim wrote to `real` (call after a successful write).
    pub fn after_write(&mut self, ws: &Workspace, real: &Path) {
        let rel = ws.rel(real);
        let hash = current_hash(real);
        let Some(cp) = self.current.as_mut() else {
            return;
        };
        if let Some(f) = cp.files.iter_mut().find(|f| f.path == rel) {
            f.written_hash = hash;
        }
        let cp = cp.clone();
        self.save_manifest(ws, &cp);
    }

    /// Forget an original saved by `before_write` when the change did not
    /// happen (refused, denied, or failed) and Whim has not written the file yet.
    pub fn cancel_write(&mut self, real: &Path, ws: &Workspace) {
        let rel = ws.rel(real);
        let dir = self.current.as_ref().and_then(|cp| self.cp_dir(cp.id));
        let Some(cp) = self.current.as_mut() else {
            return;
        };
        if let Some(i) = cp
            .files
            .iter()
            .position(|f| f.path == rel && f.written_hash.is_none())
        {
            let f = cp.files.remove(i);
            if let (Some(name), Some(dir)) = (f.blob, dir)
                && is_safe_blob_name(&name)
            {
                let _ = fs::remove_file(dir.join(name));
            }
        }
    }

    /// Count a shell command that ran during the current task.
    pub fn note_command(&mut self, ws: &Workspace) {
        if let Some(cp) = self.current.as_mut() {
            cp.commands += 1;
            if !cp.files.is_empty() {
                let cp = cp.clone();
                self.save_manifest(ws, &cp);
            }
        }
    }

    /// Restore the files of the most recent task that changed files.
    ///
    /// Without `force`, nothing is changed if any file differs from what Whim
    /// last wrote to it; the error lists those files.
    pub fn undo(&mut self, ws: &Workspace, force: bool) -> Result<UndoReport, String> {
        self.restore(ws, force, None, None)
    }

    /// Restore through a checkpoint (inclusive), or just the most recent
    /// change to one file. Check the entire chain before touching the tree.
    pub fn restore(
        &mut self,
        ws: &Workspace,
        force: bool,
        file: Option<&str>,
        through: Option<u32>,
    ) -> Result<UndoReport, String> {
        self.finish();
        self.reload_from_disk();
        let Some(last) = self.done.last() else {
            return Err("nothing to undo: no file changes from Whim's edit/write tools are recorded in this session".into());
        };
        let selected = file
            .map(|p| ws.resolve(p).map(|r| ws.rel(&r)).map_err(|e| e.to_string()))
            .transpose()?;
        let start = if let Some(id) = through {
            self.done
                .iter()
                .position(|cp| cp.id == id)
                .ok_or_else(|| format!("no checkpoint {id}"))?
        } else if let Some(path) = &selected {
            self.done
                .iter()
                .rposition(|cp| cp.files.iter().any(|f| &f.path == path))
                .ok_or("no checkpoint for this file")?
        } else {
            self.done.len() - 1
        };
        let matches = |f: &FileEntry| selected.as_ref().is_none_or(|p| p == &f.path);
        let mut expected = std::collections::HashMap::new();
        let mut conflicts = Vec::new();
        let mut steps = Vec::new();
        for (i, cp) in self.done.iter().enumerate().skip(start).rev() {
            let mut targets = Vec::new();
            for f in cp.files.iter().filter(|f| matches(f)) {
                let real = ws
                    .resolve(&f.path)
                    .map_err(|e| format!("cannot undo {}: {e}", f.path))?;
                let now = expected
                    .get(&real)
                    .copied()
                    .unwrap_or_else(|| current_hash(&real));
                if now != f.written_hash && (now.is_some() || f.existed) {
                    conflicts.push(f.path.clone());
                }
                // Only the multi-checkpoint path needs to simulate earlier
                // states. A single undo reads each original just once.
                if through.is_some() {
                    let hash = if f.existed {
                        Some(content_hash(&self.original(ws, cp.id, f)?))
                    } else {
                        None
                    };
                    expected.insert(real.clone(), hash);
                }
                targets.push(real);
            }
            if !targets.is_empty() {
                steps.push((i, targets));
            }
        }
        if steps.is_empty() {
            return Err("no matching file changes".into());
        }
        if !conflicts.is_empty() && !force {
            return Err(format!(
                "not undone: changed since Whim edited them: {}. Use /undo --force to restore them anyway.",
                conflicts.join(", ")
            ));
        }
        let mut report = UndoReport {
            task: if steps.len() == 1 {
                self.done[steps[0].0].task.clone()
            } else {
                format!("checkpoints {} through {}", self.done[start].id, last.id)
            },
            restored: Vec::new(),
            removed: Vec::new(),
            commands: 0,
            warnings: Vec::new(),
        };
        // Validate and read all blobs before modifying any workspace files.
        let mut planned_steps = Vec::with_capacity(steps.len());
        for (i, targets) in steps {
            let cp = self.done[i].clone();
            let mut planned_files = Vec::with_capacity(targets.len());
            for (f, real) in cp
                .files
                .iter()
                .rev()
                .filter(|f| matches(f))
                .zip(targets.iter().rev())
            {
                let data = if f.existed {
                    Some(self.original(ws, cp.id, f)?)
                } else {
                    None
                };
                planned_files.push((f.path.clone(), real.clone(), data));
            }
            planned_steps.push((i, cp, planned_files));
        }

        for (i, cp, planned_files) in planned_steps {
            report.commands = report.commands.saturating_add(cp.commands);
            let mut done_paths = Vec::new();
            for (path, real, data) in planned_files {
                if let Some(data) = data {
                    fileio::atomic_write(ws, &real, &data)
                        .map_err(|e| format!("cannot restore {path}: {e}"))?;
                    report.restored.push(path.clone());
                } else if fs::symlink_metadata(&real).is_ok_and(|m| m.is_file()) {
                    fs::remove_file(&real).map_err(|e| format!("cannot remove {path}: {e}"))?;
                    report.removed.push(path.clone());
                }
                done_paths.push(path);
            }
            let cp_dir = self.cp_dir(cp.id);
            let mut remaining = cp_dir
                .as_ref()
                .and_then(|d| read_manifest(&d.join("manifest.json")))
                .unwrap_or_else(|| cp.clone());
            remaining.files.retain(|f| !done_paths.contains(&f.path));
            if remaining.files.is_empty() {
                if let Err(e) = self.save_next_id(ws) {
                    report.warnings.push(e);
                }
                if let Some(d) = cp_dir
                    && let Err(e) = fs::remove_dir_all(&d)
                {
                    report
                        .warnings
                        .push(format!("cannot retire restored checkpoint {}: {e}", cp.id));
                }
                self.done.remove(i);
            } else {
                if let Some(d) = cp_dir {
                    match serde_json::to_vec_pretty(&remaining) {
                        Ok(bytes) => {
                            if let Err(e) =
                                fileio::atomic_write_private(ws, &d.join("manifest.json"), &bytes)
                            {
                                report.warnings.push(format!(
                                    "cannot update checkpoint {} manifest: {e}",
                                    cp.id
                                ));
                            }
                        }
                        Err(e) => report.warnings.push(format!(
                            "cannot serialize checkpoint {} manifest: {e}",
                            cp.id
                        )),
                    }
                }
                self.done[i] = remaining;
            }
        }
        Ok(report)
    }

    fn original(&self, ws: &Workspace, id: u32, f: &FileEntry) -> Result<Vec<u8>, String> {
        if let Some(bytes) = &f.original {
            return Ok(bytes.clone());
        }
        let name = f
            .blob
            .as_deref()
            .filter(|s| is_safe_blob_name(s) && s.ends_with(".orig"))
            .ok_or_else(|| format!("invalid saved original name for {}", f.path))?;
        let path = self
            .cp_dir(id)
            .ok_or_else(|| format!("saved original of {} is missing", f.path))?
            .join(name);
        let (mut file, _) = ws
            .open_file(&path)
            .map_err(|e| format!("cannot read saved original of {}: {e}", f.path))?;
        fileio::read_limited(&mut file, MAX_ORIGINAL_BYTES)
            .map_err(|e| format!("cannot read saved original of {}: {e}", f.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(persist: bool) -> (tempfile::TempDir, Workspace, Checkpoints) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        let store = persist.then(|| ws.root().join(".whim/cp"));
        (dir, ws, Checkpoints::open(store))
    }

    fn write(cps: &mut Checkpoints, ws: &Workspace, rel: &str, data: &str) {
        let real = ws.resolve(rel).unwrap();
        cps.before_write(ws, &real).unwrap();
        fileio::atomic_write(ws, &real, data.as_bytes()).unwrap();
        cps.after_write(ws, &real);
    }

    fn read(ws: &Workspace, rel: &str) -> Option<String> {
        fs::read_to_string(ws.root().join(rel)).ok()
    }

    #[test]
    fn undo_restores_edits_and_removes_created_files_task_by_task() {
        for persist in [false, true] {
            let (_d, ws, mut cps) = setup(persist);
            fs::write(ws.root().join("a.txt"), "v0").unwrap();
            cps.begin("task one");
            write(&mut cps, &ws, "a.txt", "v1");
            cps.begin("task two");
            write(&mut cps, &ws, "a.txt", "v2");
            write(&mut cps, &ws, "a.txt", "v3");
            write(&mut cps, &ws, "new/b.txt", "new");
            cps.note_command(&ws);
            assert_eq!(cps.list().len(), 2);

            let r = cps.undo(&ws, false).unwrap();
            assert_eq!(r.task, "task two");
            assert_eq!(r.restored, ["a.txt"]);
            assert_eq!(r.removed, ["new/b.txt"]);
            assert_eq!(r.commands, 1);
            assert!(r.model_note().contains("a.txt, new/b.txt"));
            assert_eq!(read(&ws, "a.txt").as_deref(), Some("v1"));
            assert_eq!(read(&ws, "new/b.txt"), None);

            cps.undo(&ws, false).unwrap();
            assert_eq!(read(&ws, "a.txt").as_deref(), Some("v0"));
            assert!(
                cps.undo(&ws, false)
                    .unwrap_err()
                    .contains("nothing to undo")
            );
        }
    }

    #[test]
    fn selective_restore_survives_reopen_and_checks_intervening_edits() {
        let (_d, ws, mut c) = setup(true);
        c.begin("first");
        write(&mut c, &ws, "a", "first");
        write(&mut c, &ws, "b", "first");
        fs::write(ws.root().join("a"), "external").unwrap();
        c.begin("second");
        write(&mut c, &ws, "a", "second");
        write(&mut c, &ws, "b", "second");
        assert!(c.restore(&ws, false, None, Some(1)).is_err());
        assert_eq!(read(&ws, "b").as_deref(), Some("second"));
        c.restore(&ws, false, Some("b"), None).unwrap();
        let mut c = Checkpoints::open(Some(ws.root().join(".whim/cp")));
        assert_eq!(c.list()[1].files.len(), 1);
        assert_eq!(read(&ws, "b").as_deref(), Some("first"));
        c.restore(&ws, false, Some("b"), Some(1)).unwrap();
        assert!(read(&ws, "b").is_none());
        assert_eq!(read(&ws, "a").as_deref(), Some("second"));
        c.restore(&ws, true, None, Some(1)).unwrap();
        assert!(read(&ws, "a").is_none() && c.list().is_empty());
    }

    #[test]
    fn changes_after_whim_wrote_block_undo_unless_forced() {
        let (_d, ws, mut cps) = setup(true);
        fs::write(ws.root().join("a.txt"), "v0").unwrap();
        cps.begin("t");
        write(&mut cps, &ws, "a.txt", "v1");
        fs::write(ws.root().join("a.txt"), "user edit").unwrap();
        let err = cps.undo(&ws, false).unwrap_err();
        assert!(err.contains("a.txt") && err.contains("--force"), "{err}");
        assert_eq!(read(&ws, "a.txt").as_deref(), Some("user edit"));
        cps.undo(&ws, true).unwrap();
        assert_eq!(read(&ws, "a.txt").as_deref(), Some("v0"));
    }

    #[test]
    fn checkpoints_survive_reopening_the_store() {
        let (_d, ws, mut cps) = setup(true);
        fs::write(ws.root().join("a.txt"), "v0").unwrap();
        cps.begin("persisted task");
        write(&mut cps, &ws, "a.txt", "v1");
        cps.begin("read-only task");
        drop(cps);
        let mut again = Checkpoints::open(Some(ws.root().join(".whim/cp")));
        assert_eq!(again.list().len(), 1);
        again.begin("next");
        assert_eq!(again.list()[0].task, "persisted task");
        let r = again.undo(&ws, false).unwrap();
        assert_eq!(r.restored, ["a.txt"]);
        assert_eq!(read(&ws, "a.txt").as_deref(), Some("v0"));
        assert!(!ws.root().join(".whim/cp/1").exists());
    }

    #[test]
    fn refused_writes_leave_nothing_to_undo() {
        let (_d, ws, mut cps) = setup(true);
        fs::write(ws.root().join("a.txt"), "v0").unwrap();
        cps.begin("t");
        let real = ws.resolve("a.txt").unwrap();
        cps.before_write(&ws, &real).unwrap();
        cps.cancel_write(&real, &ws);
        assert!(cps.list().is_empty());
        write(&mut cps, &ws, "a.txt", "v1");
        // A later refused write to an already-changed file keeps its checkpoint.
        cps.before_write(&ws, &real).unwrap();
        cps.cancel_write(&real, &ws);
        assert_eq!(cps.list()[0].files.len(), 1);
        cps.undo(&ws, false).unwrap();
        assert_eq!(read(&ws, "a.txt").as_deref(), Some("v0"));
    }

    #[test]
    fn tasks_without_file_changes_leave_no_checkpoint() {
        let (_d, ws, mut cps) = setup(true);
        cps.begin("just looking");
        cps.note_command(&ws);
        cps.begin("again");
        assert!(cps.list().is_empty());
        assert!(!ws.root().join(".whim/cp").exists());
    }

    #[test]
    fn safe_blob_name_rejects_traversal_separators_and_nul() {
        assert!(is_safe_blob_name("0-12345.orig"));
        assert!(!is_safe_blob_name(""));
        assert!(!is_safe_blob_name("."));
        assert!(!is_safe_blob_name(".."));
        assert!(!is_safe_blob_name("../secret.txt"));
        assert!(!is_safe_blob_name("..\\secret.txt"));
        assert!(!is_safe_blob_name("sub/0.orig"));
        assert!(!is_safe_blob_name("sub\\0.orig"));
        assert!(!is_safe_blob_name("/etc/passwd"));
        assert!(!is_safe_blob_name("C:\\Windows\\win.ini"));
        assert!(!is_safe_blob_name("0\0.orig"));
    }

    #[test]
    fn open_rejects_crafted_manifests_with_traversal_or_absolute_blobs() {
        let (_d, ws, _) = setup(true);
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "top-secret").unwrap();
        fs::write(ws.root().join("a.txt"), "current").unwrap();

        let store = ws.root().join(".whim/cp");
        for (id, bad_blob) in [
            (1u32, "../../../etc/passwd".to_string()),
            (2u32, secret.to_string_lossy().into_owned()),
            (3u32, "..\\secret.txt".to_string()),
        ] {
            let cp_dir = store.join(id.to_string());
            fs::create_dir_all(&cp_dir).unwrap();
            let cp = Checkpoint {
                id,
                task: "crafted".into(),
                files: vec![FileEntry {
                    path: "a.txt".into(),
                    existed: true,
                    blob: Some(bad_blob),
                    written_hash: None,
                    original: None,
                }],
                commands: 0,
            };
            fs::write(
                cp_dir.join("manifest.json"),
                serde_json::to_vec(&cp).unwrap(),
            )
            .unwrap();
        }

        let loaded = Checkpoints::open(Some(store));
        assert!(
            loaded.list().is_empty(),
            "crafted manifests with invalid blob names must be dropped"
        );
    }

    #[cfg(unix)]
    #[test]
    fn open_skips_symlinked_checkpoint_dir_and_manifest() {
        let (_d, ws, _) = setup(true);
        let outside = tempfile::tempdir().unwrap();
        let store = ws.root().join(".whim/cp");
        fs::create_dir_all(&store).unwrap();

        // Symlinked checkpoint directory
        let ext_cp = outside.path().join("1");
        fs::create_dir_all(&ext_cp).unwrap();
        let cp1 = Checkpoint {
            id: 1,
            task: "ext".into(),
            files: vec![FileEntry {
                path: "a.txt".into(),
                existed: true,
                blob: Some("0.orig".into()),
                written_hash: None,
                original: None,
            }],
            commands: 0,
        };
        fs::write(
            ext_cp.join("manifest.json"),
            serde_json::to_vec(&cp1).unwrap(),
        )
        .unwrap();
        std::os::unix::fs::symlink(&ext_cp, store.join("1")).unwrap();

        // Real checkpoint directory with symlinked manifest.json
        let cp2_dir = store.join("2");
        fs::create_dir_all(&cp2_dir).unwrap();
        let ext_manifest = outside.path().join("m2.json");
        let cp2 = Checkpoint { id: 2, ..cp1 };
        fs::write(&ext_manifest, serde_json::to_vec(&cp2).unwrap()).unwrap();
        std::os::unix::fs::symlink(&ext_manifest, cp2_dir.join("manifest.json")).unwrap();

        let loaded = Checkpoints::open(Some(store));
        assert!(loaded.list().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn undo_refuses_symlinked_blob_without_modifying_workspace() {
        let (_d, ws, mut cps) = setup(true);
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "top-secret").unwrap();

        fs::write(ws.root().join("a.txt"), "v0").unwrap();
        cps.begin("t");
        write(&mut cps, &ws, "a.txt", "v1");
        let blob_name = cps.list()[0].files[0].blob.clone().unwrap();
        let blob_path = ws.root().join(".whim/cp/1").join(&blob_name);
        fs::remove_file(&blob_path).unwrap();
        std::os::unix::fs::symlink(&secret, &blob_path).unwrap();

        let err = cps.undo(&ws, false).unwrap_err();
        assert!(err.contains("cannot read saved original"), "{err}");
        assert_eq!(read(&ws, "a.txt").as_deref(), Some("v1"));
    }

    #[test]
    fn undo_refuses_oversized_blob_without_modifying_workspace() {
        let (_d, ws, mut cps) = setup(true);
        fs::write(ws.root().join("a.txt"), "v0").unwrap();
        cps.begin("t");
        write(&mut cps, &ws, "a.txt", "v1");
        let blob_name = cps.list()[0].files[0].blob.clone().unwrap();
        let blob_path = ws.root().join(".whim/cp/1").join(&blob_name);
        let oversized = vec![b'x'; (MAX_ORIGINAL_BYTES + 1) as usize];
        fs::write(&blob_path, oversized).unwrap();

        let err = cps.undo(&ws, false).unwrap_err();
        assert!(err.contains("cannot read saved original"), "{err}");
        assert_eq!(read(&ws, "a.txt").as_deref(), Some("v1"));
    }

    #[cfg(unix)]
    #[test]
    fn checkpoint_files_have_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, ws, mut cps) = setup(true);
        fs::write(ws.root().join("a.txt"), "v0").unwrap();
        cps.begin("t");
        write(&mut cps, &ws, "a.txt", "v1");

        let cp_dir = ws.root().join(".whim/cp/1");
        let manifest_mode = fs::symlink_metadata(cp_dir.join("manifest.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(manifest_mode, 0o600);

        let blob_name = cps.list()[0].files[0].blob.clone().unwrap();
        let blob_mode = fs::symlink_metadata(cp_dir.join(blob_name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(blob_mode, 0o600);
    }

    #[test]
    fn cancel_write_ignores_invalid_blob_names() {
        let (_d, ws, mut cps) = setup(true);
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim.txt");
        fs::write(&victim, "keep").unwrap();

        fs::write(ws.root().join("a.txt"), "v0").unwrap();
        cps.begin("t");
        let real = ws.resolve("a.txt").unwrap();
        cps.before_write(&ws, &real).unwrap();
        // Tamper the in-memory blob name to an absolute outside path.
        cps.current.as_mut().unwrap().files[0].blob = Some(victim.to_string_lossy().into_owned());
        cps.cancel_write(&real, &ws);
        assert!(
            victim.exists(),
            "cancel_write must never delete paths outside the checkpoint directory"
        );
    }

    #[test]
    fn retired_checkpoint_ids_are_not_reused_after_reopen() {
        let (_d, ws, mut cps) = setup(true);
        let store = ws.root().join(".whim/cp");
        cps.begin("first");
        write(&mut cps, &ws, "a.txt", "1");
        cps.begin("second");
        write(&mut cps, &ws, "b.txt", "2");
        let second_id = cps.list()[1].id;
        assert_eq!(second_id, 2);
        cps.undo(&ws, false).unwrap();
        drop(cps);

        let mut reopened = Checkpoints::open(Some(store.clone()));
        reopened.begin("third");
        write(&mut reopened, &ws, "c.txt", "3");
        let third_id = reopened.list().last().unwrap().id;
        assert!(
            third_id > second_id,
            "expected id > {second_id}, got {third_id}"
        );
        let err = reopened
            .restore(&ws, false, None, Some(second_id))
            .unwrap_err();
        assert!(err.contains("no checkpoint"), "{err}");
    }

    #[test]
    fn disjoint_selective_restores_across_handles_do_not_reinstate_entries() {
        let (_d, ws, mut open_chat) = setup(true);
        let store = ws.root().join(".whim/cp");
        fs::write(ws.root().join("a.txt"), "a0").unwrap();
        fs::write(ws.root().join("b.txt"), "b0").unwrap();
        open_chat.begin("two files");
        write(&mut open_chat, &ws, "a.txt", "a1");
        write(&mut open_chat, &ws, "b.txt", "b1");

        // Separate CLI handle restores only a.txt.
        let mut cli = Checkpoints::open(Some(store.clone()));
        cli.restore(&ws, false, Some("a.txt"), None).unwrap();
        assert_eq!(read(&ws, "a.txt").as_deref(), Some("a0"));

        // Open chat (with stale in-memory copy containing both a.txt and b.txt)
        // restores only b.txt; it must not reinstate a.txt.
        open_chat.restore(&ws, false, Some("b.txt"), None).unwrap();
        assert_eq!(read(&ws, "b.txt").as_deref(), Some("b0"));
        assert!(open_chat.list().is_empty());

        let reopened = Checkpoints::open(Some(store));
        assert!(reopened.list().is_empty());
    }
}
