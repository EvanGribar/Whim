//! Workspace path containment and safe file opening.
//!
//! This is a correctness and accident-prevention layer for Whim's own file
//! tools. It is **not** an operating-system sandbox: it does not constrain what
//! a shell command started by `exec` can do, and a process running as the same
//! user can still race path checks in directories it controls. See
//! docs/SECURITY.md for the exact guarantees.

use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::chatgpt::is_auth_file;

/// Directory names never traversed by search or listings.
pub const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".whim",
    "__pycache__",
    "node_modules",
    ".venv",
    "venv",
    "dist",
    "target",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// The path is empty, contains NUL, or otherwise cannot be interpreted.
    Invalid(String),
    /// The resolved path is outside the workspace.
    Escape(String),
    /// The path exists but is not a regular file (FIFO, device, socket, directory).
    NotRegular(String),
    /// An I/O error occurred while resolving or opening.
    Io(String),
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PathError::Invalid(m) => write!(f, "invalid path: {m}"),
            PathError::Escape(m) => write!(f, "path escapes workspace: {m}"),
            PathError::NotRegular(m) => write!(f, "not a regular file: {m}"),
            PathError::Io(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for PathError {}

/// A canonicalized workspace root.
#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    pub fn new(root: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "workspace is not a directory",
            ));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// True when `real` (already canonical) is the root or below it.
    pub fn contains(&self, real: &Path) -> bool {
        real.starts_with(&self.root)
    }

    /// Resolve `raw` relative to the workspace, following symlinks (and Windows
    /// junctions) in every existing component, then verify containment.
    ///
    /// Missing trailing components are allowed (for new files) but may not
    /// contain `..`, so a non-existent directory can never be used to climb out.
    pub fn resolve(&self, raw: &str) -> Result<PathBuf, PathError> {
        if raw.trim().is_empty() {
            return Err(PathError::Invalid("empty path".into()));
        }
        if raw.contains('\0') {
            return Err(PathError::Invalid("path contains NUL byte".into()));
        }
        let given = Path::new(raw);
        let joined = if given.is_absolute() {
            given.to_path_buf()
        } else {
            self.root.join(given)
        };

        // Find the deepest existing ancestor and canonicalize it.
        let comps: Vec<Component<'_>> = joined.components().collect();
        let mut split = comps.len();
        let mut base: Option<PathBuf> = None;
        while split > 0 {
            let prefix: PathBuf = comps[..split].iter().collect();
            match fs::canonicalize(&prefix) {
                Ok(real) => {
                    base = Some(real);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => split -= 1,
                // A dangling symlink or permission problem: treat like missing,
                // but a symlink in the middle of the path can then never be trusted.
                Err(_) => split -= 1,
            }
        }
        let mut resolved =
            base.ok_or_else(|| PathError::Invalid(format!("cannot resolve {raw}")))?;
        for comp in &comps[split..] {
            match comp {
                Component::Normal(part) => {
                    let next = resolved.join(part);
                    // A dangling symlink as a missing component could point anywhere.
                    if fs::symlink_metadata(&next).is_ok() {
                        return Err(PathError::Escape(format!(
                            "{raw} (dangling or unreadable link)"
                        )));
                    }
                    resolved = next;
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    return Err(PathError::Invalid(format!(
                        "'..' after a missing directory in {raw}"
                    )));
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err(PathError::Invalid(format!(
                        "unexpected root component in {raw}"
                    )));
                }
            }
        }
        if !self.contains(&resolved) {
            return Err(PathError::Escape(raw.to_string()));
        }
        if is_auth_file(&resolved) {
            return Err(PathError::Invalid(format!(
                "{raw} holds Whim's sign-in tokens"
            )));
        }
        Ok(resolved)
    }

    /// POSIX-style display path relative to the root ("" for the root itself).
    pub fn rel(&self, path: &Path) -> String {
        match path.strip_prefix(&self.root) {
            Ok(rel) => rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => path.to_string_lossy().replace('\\', "/"),
        }
    }

    /// Open a resolved, in-workspace regular file for reading.
    ///
    /// Defends against the file being swapped between resolution and open:
    /// the final component is opened with `O_NOFOLLOW` and `O_NONBLOCK` (so a
    /// FIFO swapped in cannot block forever), `fstat` must report a regular
    /// file, and the path is re-resolved afterwards and must still be inside
    /// the workspace and refer to the same file.
    pub fn open_file(&self, real: &Path) -> Result<(File, Metadata), PathError> {
        if !self.contains(real) {
            return Err(PathError::Escape(real.display().to_string()));
        }
        let file =
            open_nofollow(real).map_err(|e| PathError::Io(format!("{}: {e}", self.rel(real))))?;
        let meta = file.metadata().map_err(|e| PathError::Io(e.to_string()))?;
        if !meta.is_file() {
            return Err(PathError::NotRegular(self.rel(real)));
        }
        clear_nonblocking(&file);
        let again = fs::canonicalize(real).map_err(|e| PathError::Io(e.to_string()))?;
        if !self.contains(&again) {
            return Err(PathError::Escape(format!(
                "{} changed while opening",
                self.rel(real)
            )));
        }
        if !same_file(&file, &again) {
            return Err(PathError::Escape(format!(
                "{} changed while opening",
                self.rel(real)
            )));
        }
        Ok((file, meta))
    }
}

#[cfg(unix)]
pub(crate) fn open_nofollow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(windows)]
pub(crate) fn open_nofollow(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    // Open the link itself rather than its target, then refuse it if it is one.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if file.metadata()?.file_type().is_symlink() {
        return Err(io::Error::other("refusing to follow a symlink or junction"));
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn open_nofollow(path: &Path) -> io::Result<File> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::other("refusing to follow symlink"));
    }
    File::open(path)
}

/// Open a regular file without following symlinks and without blocking on FIFOs.
pub(crate) fn open_regular_nofollow(path: &Path) -> io::Result<File> {
    let file = open_nofollow(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    clear_nonblocking(&file);
    Ok(file)
}

#[cfg(unix)]
fn clear_nonblocking(file: &File) {
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    // SAFETY: fcntl on a valid, owned descriptor.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK);
        }
    }
}

#[cfg(not(unix))]
fn clear_nonblocking(_file: &File) {}

/// Filesystem identity of an open file: (device, inode) on Unix,
/// (volume serial number, file index) on Windows.
#[cfg(unix)]
pub fn file_id(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}

#[cfg(windows)]
pub fn file_id(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: valid open handle and a properly sized out-parameter.
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            info.dwVolumeSerialNumber as u64,
            ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
        ))
    }
}

#[cfg(not(any(unix, windows)))]
pub fn file_id(_file: &File) -> io::Result<(u64, u64)> {
    Err(io::Error::other(
        "file identity is not supported on this platform",
    ))
}

/// True when `path` currently refers to the same file as the open `file`.
fn same_file(file: &File, path: &Path) -> bool {
    match (file_id(file), open_nofollow(path).and_then(|f| file_id(&f))) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let w = Workspace::new(dir.path()).unwrap();
        (dir, w)
    }

    #[test]
    fn resolves_inside_and_new_files() {
        let (_d, w) = ws();
        let p = w.resolve("src/app.rs").unwrap();
        assert_eq!(p, w.root().join("src").join("app.rs"));
    }

    #[test]
    fn rejects_traversal_empty_and_nul() {
        let (_d, w) = ws();
        assert!(matches!(w.resolve("../x"), Err(PathError::Escape(_))));
        assert!(matches!(w.resolve("  "), Err(PathError::Invalid(_))));
        assert!(matches!(w.resolve("a\0b"), Err(PathError::Invalid(_))));
        // Unix walks `..` through the filesystem, so a `..` after a missing
        // directory is refused as invalid. Windows collapses `..` lexically
        // before touching the disk (as it also does when opening), so the same
        // path resolves outside the root and is refused as an escape.
        assert!(matches!(
            w.resolve("missing/../../x"),
            Err(PathError::Invalid(_) | PathError::Escape(_))
        ));
    }

    #[test]
    fn rejects_absolute_outside() {
        let (_d, w) = ws();
        let other = tempfile::tempdir().unwrap();
        let raw = other.path().join("f.txt");
        assert!(matches!(
            w.resolve(raw.to_str().unwrap()),
            Err(PathError::Escape(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escapes() {
        let (_d, w) = ws();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "s3cret").unwrap();
        std::os::unix::fs::symlink(outside.path(), w.root().join("link")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), w.root().join("f")).unwrap();
        assert!(matches!(
            w.resolve("link/secret.txt"),
            Err(PathError::Escape(_))
        ));
        assert!(matches!(
            w.resolve("link/new.txt"),
            Err(PathError::Escape(_))
        ));
        assert!(matches!(w.resolve("f"), Err(PathError::Escape(_))));
        // Dangling link used as a new-file target.
        std::os::unix::fs::symlink("/nonexistent/whim-target", w.root().join("dangling")).unwrap();
        assert!(w.resolve("dangling").is_err());
    }

    #[test]
    fn file_identity_distinguishes_same_size_files() {
        let (_d, w) = ws();
        fs::write(w.root().join("a.txt"), "same-size-1").unwrap();
        fs::write(w.root().join("b.txt"), "same-size-2").unwrap();
        let a = File::open(w.root().join("a.txt")).unwrap();
        assert!(same_file(&a, &w.root().join("a.txt")));
        assert!(
            !same_file(&a, &w.root().join("b.txt")),
            "equal length must not imply identity"
        );
        let (_, meta) = w.open_file(&w.resolve("b.txt").unwrap()).unwrap();
        assert_eq!(meta.len(), 11);
    }

    #[cfg(unix)]
    #[test]
    fn open_refuses_fifo() {
        let (_d, w) = ws();
        let fifo = w.root().join("pipe");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: valid C string path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let real = w.resolve("pipe").unwrap();
        assert!(matches!(w.open_file(&real), Err(PathError::NotRegular(_))));
    }

    #[cfg(unix)]
    #[test]
    fn same_file_rejects_symlinks_and_fifos_without_blocking() {
        let (_d, w) = ws();
        let target = w.root().join("a.txt");
        fs::write(&target, "hello").unwrap();
        let file = File::open(&target).unwrap();

        let link = w.root().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(
            !same_file(&file, &link),
            "same_file must not follow symlinks"
        );

        let fifo = w.root().join("pipe");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: valid C string path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(
            !same_file(&file, &fifo),
            "same_file must reject FIFOs without blocking"
        );
    }
}
