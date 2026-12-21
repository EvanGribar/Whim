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

impl Checkpoints {
    /// Checkpoints stored under `dir` (created on first use), loading any saved ones.
    pub fn open(dir: Option<PathBuf>) -> Self {
        let mut cps = Self {
            dir,
            ..Self::default()
        };
        if let Some(d) = &cps.dir
            && let Ok(rd) = fs::read_dir(d)
        {
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else {
                    continue;
                };
                if !ft.is_dir() || ft.is_symlink() {
                    continue;
                }
                let Ok(mut file) = open_regular_nofollow(&e.path().join("manifest.json")) else {
                    continue;
                };
                let Ok(raw) = fileio::read_limited(&mut file, MAX_MANIFEST_BYTES) else {
                    continue;
                };
                if let Ok(cp) = serde_json::from_slice::<Checkpoint>(&raw)
                    && e.file_name().to_string_lossy() == cp.id.to_string()
                    && !cp.files.is_empty()
                    && cp
                        .files
                        .iter()
                        .all(|f| f.blob.as_deref().is_none_or(is_safe_blob_name))
                {
                    cps.done.push(cp);
                }
            }
        }
        cps.done.sort_by_key(|c| c.id);
        cps.next_id = cps.done.last().map_or(1, |c| c.id + 1);
        cps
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
        self.next_id += 1;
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
        self.finish();
        let Some(cp) = self.done.last() else {
            return Err("nothing to undo: no file changes from Whim's edit/write tools are recorded in this session".into());
        };
        let mut targets = Vec::new();
        let mut conflicts = Vec::new();
        for f in &cp.files {
            let real = ws
                .resolve(&f.path)
                .map_err(|e| format!("cannot undo {}: {e}", f.path))?;
            let now = current_hash(&real);
            if now != f.written_hash && !(now.is_none() && !f.existed) {
                conflicts.push(f.path.clone());
            }
            targets.push(real);
        }
        if !conflicts.is_empty() && !force {
            return Err(format!(
                "not undone: changed since Whim edited them: {}. Use /undo --force to restore them anyway.",
                conflicts.join(", ")
            ));
        }
        let dir = self.cp_dir(cp.id);
        let mut report = UndoReport {
            task: cp.task.clone(),
            restored: Vec::new(),
            removed: Vec::new(),
            commands: cp.commands,
        };
        let mut planned = Vec::with_capacity(cp.files.len());
        // Newest first, so a file written more than once ends at its first original.
        // Validate and read all blobs before modifying any workspace files.
        for (f, real) in cp.files.iter().zip(&targets).rev() {
            if f.existed {
                let data = match (&f.original, &f.blob, &dir) {
                    (Some(d), _, _) => d.clone(),
                    (None, Some(name), Some(dir)) => {
                        if !is_safe_blob_name(name) {
                            return Err(format!("invalid saved original name for {}", f.path));
                        }
                        let mut file = open_regular_nofollow(&dir.join(name)).map_err(|e| {
                            format!("cannot read saved original of {}: {e}", f.path)
                        })?;
                        fileio::read_limited(&mut file, MAX_ORIGINAL_BYTES)
                            .map_err(|e| format!("cannot read saved original of {}: {e}", f.path))?
                    }
                    _ => return Err(format!("saved original of {} is missing", f.path)),
                };
                planned.push((f, real, Some(data)));
            } else {
                planned.push((f, real, None));
            }
        }
        for (f, real, data) in planned {
            if let Some(data) = data {
                fileio::atomic_write(ws, real, &data)
                    .map_err(|e| format!("cannot restore {}: {e}", f.path))?;
                report.restored.push(f.path.clone());
            } else if fs::symlink_metadata(real).is_ok_and(|m| m.is_file()) {
                fs::remove_file(real).map_err(|e| format!("cannot remove {}: {e}", f.path))?;
                report.removed.push(f.path.clone());
            }
        }
        if let Some(d) = dir {
            let _ = fs::remove_dir_all(d);
        }
        self.done.pop();
        Ok(report)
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
}
