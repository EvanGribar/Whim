//! Fidelity-preserving text handling, bounded line reading and atomic writes.

use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;

use crate::workspace::{PathError, Workspace};

pub const BINARY_SNIFF_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// UTF-8 or unknown 8-bit data, handled as raw bytes (always byte-faithful).
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

impl Encoding {
    pub fn bom(self) -> &'static [u8] {
        match self {
            Encoding::Utf8 => b"",
            Encoding::Utf8Bom => b"\xEF\xBB\xBF",
            Encoding::Utf16Le => b"\xFF\xFE",
            Encoding::Utf16Be => b"\xFE\xFF",
        }
    }

    pub fn sniff(head: &[u8]) -> Encoding {
        if head.starts_with(b"\xEF\xBB\xBF") {
            Encoding::Utf8Bom
        } else if head.starts_with(b"\xFF\xFE") {
            Encoding::Utf16Le
        } else if head.starts_with(b"\xFE\xFF") {
            Encoding::Utf16Be
        } else {
            Encoding::Utf8
        }
    }

    pub fn is_utf16(self) -> bool {
        matches!(self, Encoding::Utf16Le | Encoding::Utf16Be)
    }
}

pub fn looks_binary(head: &[u8]) -> bool {
    if Encoding::sniff(head).is_utf16() {
        return false;
    }
    memchr::memchr(0, &head[..head.len().min(BINARY_SNIFF_BYTES)]).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Newline {
    None,
    Lf,
    CrLf,
    Cr,
}

impl Newline {
    pub fn as_str(self) -> &'static str {
        match self {
            Newline::None | Newline::Lf => "\n",
            Newline::CrLf => "\r\n",
            Newline::Cr => "\r",
        }
    }
}

/// Dominant newline style of `data`.
pub fn detect_newline(data: &[u8]) -> Newline {
    let crlf = memchr::memmem::find_iter(data, b"\r\n").count();
    let lf = memchr::memchr_iter(b'\n', data).count() - crlf;
    let cr = memchr::memchr_iter(b'\r', data).count() - crlf;
    if crlf == 0 && lf == 0 && cr == 0 {
        return Newline::None;
    }
    if crlf >= lf && crlf >= cr {
        Newline::CrLf
    } else if lf >= cr {
        Newline::Lf
    } else {
        Newline::Cr
    }
}

/// Convert all newline styles in `text` to `nl`.
pub fn to_newline(text: &str, nl: Newline) -> String {
    let unified = text.replace("\r\n", "\n");
    match nl {
        Newline::None | Newline::Lf => unified,
        Newline::CrLf => unified.replace('\r', "\n").replace('\n', "\r\n"),
        Newline::Cr => unified.replace('\n', "\r"),
    }
}

/// A file's bytes split into encoding and a byte body that edits operate on.
///
/// UTF-8 (and unknown 8-bit) files are edited as raw bytes, so invalid
/// sequences and unrelated content are preserved exactly. UTF-16 files (with a
/// BOM) are transcoded to UTF-8 for editing and transcoded back on write.
#[derive(Debug, Clone)]
pub struct TextBody {
    pub encoding: Encoding,
    pub body: Vec<u8>,
}

impl TextBody {
    pub fn decode(data: &[u8]) -> Result<TextBody, String> {
        let encoding = Encoding::sniff(data);
        let rest = &data[encoding.bom().len()..];
        let body = match encoding {
            Encoding::Utf8 | Encoding::Utf8Bom => rest.to_vec(),
            Encoding::Utf16Le | Encoding::Utf16Be => {
                if !rest.len().is_multiple_of(2) {
                    return Err("malformed UTF-16 (odd byte count)".into());
                }
                let units: Vec<u16> = rest
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| {
                        if encoding == Encoding::Utf16Le {
                            u16::from_le_bytes([c[0], c[1]])
                        } else {
                            u16::from_be_bytes([c[0], c[1]])
                        }
                    })
                    .collect();
                String::from_utf16(&units)
                    .map_err(|_| "malformed UTF-16".to_string())?
                    .into_bytes()
            }
        };
        Ok(TextBody { encoding, body })
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = self.encoding.bom().to_vec();
        match self.encoding {
            Encoding::Utf8 | Encoding::Utf8Bom => out.extend_from_slice(&self.body),
            Encoding::Utf16Le | Encoding::Utf16Be => {
                let text = std::str::from_utf8(&self.body)
                    .map_err(|_| "edit produced invalid UTF-8 for a UTF-16 file".to_string())?;
                for unit in text.encode_utf16() {
                    let b = if self.encoding == Encoding::Utf16Le {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    };
                    out.extend_from_slice(&b);
                }
            }
        }
        Ok(out)
    }
}

/// Read at most `limit` bytes; error if the file is larger.
pub fn read_limited(reader: &mut impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    reader.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::other(format!("file exceeds {limit} byte limit")));
    }
    Ok(data)
}

/// A file's text for showing to a person, or `None` when it is missing,
/// binary, unreadable or larger than `limit`. Invalid UTF-8 is replaced.
pub fn display_text(ws: &Workspace, real: &Path, limit: u64) -> Option<String> {
    let (mut file, _) = ws.open_file(real).ok()?;
    let data = read_limited(&mut file, limit).ok()?;
    if looks_binary(&data) {
        return None;
    }
    let body = TextBody::decode(&data).ok()?.body;
    Some(String::from_utf8_lossy(&body).into_owned())
}

/// One line yielded by [`BoundedLines`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub truncated: bool,
}

/// Iterates lines of a UTF-8/8-bit stream with O(max_line_bytes) memory.
///
/// Overlong lines (minified bundles, logs) are cut at `max_line_bytes` and the
/// remainder is skipped without being buffered. `\r\n` and `\n` both end a line.
pub struct BoundedLines<R: BufRead> {
    reader: R,
    max_line_bytes: usize,
    done: bool,
}

impl<R: BufRead> BoundedLines<R> {
    pub fn new(reader: R, max_line_bytes: usize) -> Self {
        Self {
            reader,
            max_line_bytes: max_line_bytes.max(16),
            done: false,
        }
    }
}

impl<R: BufRead> Iterator for BoundedLines<R> {
    type Item = io::Result<Line>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut buf: Vec<u8> = Vec::new();
        let mut truncated = false;
        let mut saw_any = false;
        loop {
            let chunk = match self.reader.fill_buf() {
                Ok(c) => c,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Some(Err(e)),
            };
            if chunk.is_empty() {
                self.done = true;
                if !saw_any {
                    return None;
                }
                break;
            }
            saw_any = true;
            let (take, found) = match memchr::memchr(b'\n', chunk) {
                Some(i) => (i + 1, true),
                None => (chunk.len(), false),
            };
            let content = if found {
                &chunk[..take - 1]
            } else {
                &chunk[..take]
            };
            let room = self.max_line_bytes.saturating_sub(buf.len());
            if content.len() > room {
                buf.extend_from_slice(&content[..room]);
                truncated = true;
            } else if !truncated {
                buf.extend_from_slice(content);
            }
            self.reader.consume(take);
            if found {
                break;
            }
        }
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        Some(Ok(Line {
            text: String::from_utf8_lossy(&buf).into_owned(),
            truncated,
        }))
    }
}

#[cfg(unix)]
fn default_file_mode() -> u32 {
    use std::sync::OnceLock;
    static MODE: OnceLock<u32> = OnceLock::new();
    *MODE.get_or_init(|| {
        // SAFETY: umask is process-global; read once and restore immediately.
        let mask = unsafe {
            let m = libc::umask(0o022);
            libc::umask(m);
            m
        };
        0o666 & !(mask as u32)
    })
}

/// Atomically replace `target` (an already-resolved in-workspace path) with `data`.
///
/// - The temp file is created by `tempfile` in the same directory with
///   `O_CREAT|O_EXCL`, an unpredictable name and mode 0600 while written.
/// - Data is fsync'd before the rename, so readers see the old or the new
///   content, never a partial file.
/// - Permission bits of an existing file are preserved (umask-derived for new
///   files). Ownership, ACLs, xattrs and hard links are not preserved.
/// - The parent directory's containment is re-checked right before the rename.
pub fn atomic_write(ws: &Workspace, target: &Path, data: &[u8]) -> Result<(), PathError> {
    let parent = target
        .parent()
        .ok_or_else(|| PathError::Invalid("no parent directory".into()))?;
    let io_err = |e: io::Error| PathError::Io(e.to_string());
    fs::create_dir_all(parent).map_err(io_err)?;
    let check_parent = || -> Result<(), PathError> {
        let real = fs::canonicalize(parent).map_err(io_err)?;
        if !ws.contains(&real) {
            return Err(PathError::Escape(format!(
                "{} (parent directory)",
                ws.rel(parent)
            )));
        }
        Ok(())
    };
    check_parent()?;

    let existing_perms = fs::metadata(target).ok().map(|m| m.permissions());
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(".whim-tmp")
        .tempfile_in(parent)
        .map_err(io_err)?;
    tmp.write_all(data).map_err(io_err)?;
    tmp.as_file().sync_all().map_err(io_err)?;
    // New files get the umask-derived mode (tempfile creates them 0600).
    #[cfg(unix)]
    let existing_perms = existing_perms.or_else(|| {
        use std::os::unix::fs::PermissionsExt;
        Some(fs::Permissions::from_mode(default_file_mode()))
    });
    if let Some(p) = existing_perms {
        fs::set_permissions(tmp.path(), p).map_err(io_err)?;
    }
    check_parent()?;
    tmp.persist(target).map_err(|e| io_err(e.error))?;
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_detection_and_conversion() {
        assert_eq!(detect_newline(b"a\r\nb\r\nc\n"), Newline::CrLf);
        assert_eq!(detect_newline(b"a\nb\n"), Newline::Lf);
        assert_eq!(detect_newline(b"abc"), Newline::None);
        assert_eq!(to_newline("a\nb\r\nc", Newline::CrLf), "a\r\nb\r\nc");
    }

    #[test]
    fn utf16_roundtrip() {
        let mut data = b"\xFF\xFE".to_vec();
        for u in "héllo\r\n".encode_utf16() {
            data.extend_from_slice(&u.to_le_bytes());
        }
        let tb = TextBody::decode(&data).unwrap();
        assert_eq!(tb.encoding, Encoding::Utf16Le);
        assert_eq!(tb.body, "héllo\r\n".as_bytes());
        assert_eq!(tb.encode().unwrap(), data);
    }

    #[test]
    fn invalid_utf8_preserved() {
        let data = b"ok \xff\xfe bytes\n".to_vec();
        let tb = TextBody::decode(&data).unwrap();
        assert_eq!(tb.encode().unwrap(), data);
        assert!(!looks_binary(&data));
        assert!(looks_binary(b"\x7fELF\x00\x01"));
    }

    #[test]
    fn bounded_lines_truncate_without_buffering() {
        let mut data = vec![b'x'; 100_000];
        data.extend_from_slice(b"\r\nshort\nlast");
        let lines: Vec<Line> = BoundedLines::new(io::BufReader::with_capacity(64, &data[..]), 50)
            .map(|l| l.unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text.len(), 50);
        assert!(lines[0].truncated);
        assert_eq!(
            lines[1],
            Line {
                text: "short".into(),
                truncated: false
            }
        );
        assert_eq!(
            lines[2],
            Line {
                text: "last".into(),
                truncated: false
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_mode_and_leaves_no_temp() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        let target = ws.root().join("run.sh");
        fs::write(&target, "old").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        atomic_write(&ws, &target, b"new").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let names: Vec<_> = fs::read_dir(ws.root())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "temp file left behind: {names:?}");
    }
}
