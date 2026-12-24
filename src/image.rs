//! Images attached to a user message. Only a reference is kept in the
//! transcript; the encoded data is stored once per session, so saving the
//! transcript after every step stays cheap.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::fileio;
use crate::mcp::http::base64;
use crate::text;
use crate::workspace::{Workspace, open_regular_nofollow};

pub const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
/// Images attached to one message.
pub const MAX_IMAGES: usize = 8;
/// Rough prompt cost of one image. Providers count them differently.
pub const IMAGE_TOKENS: usize = 1_600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    /// File name shown to the user.
    pub name: String,
    id: String,
    mime: String,
    #[serde(skip)]
    data: Arc<str>,
}

fn too_large(name: &dyn std::fmt::Display) -> String {
    let limit = MAX_IMAGE_BYTES / 1024 / 1024;
    format!("image {name}: larger than {limit} MiB")
}

fn wrong_type(name: &dyn std::fmt::Display) -> String {
    format!("image {name}: not a PNG, JPEG, GIF or WebP file")
}

/// The type is taken from the content, never from the file name.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

impl Image {
    pub fn load(path: &Path) -> Result<Self, String> {
        let shown = path.display();
        // A clear message for the usual mistakes. The open below refuses these too,
        // without waiting on a FIFO that appears in between.
        let meta = std::fs::metadata(path).map_err(|e| format!("image {shown}: {e}"))?;
        if !meta.is_file() {
            return Err(format!("image {shown}: not a regular file"));
        }
        let mut bytes = Vec::new();
        // The user named the path, so a link to an image is fine.
        std::fs::canonicalize(path)
            .and_then(|p| open_regular_nofollow(&p))
            .and_then(|f| f.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|e| format!("image {shown}: {e}"))?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Err(too_large(&shown));
        }
        let mime = sniff(&bytes).ok_or_else(|| wrong_type(&shown))?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Ok(Self::new(&name, mime, &bytes))
    }

    /// An image that is already in memory, such as one pasted into a window.
    pub fn from_bytes(name: &str, bytes: &[u8]) -> Result<Self, String> {
        let shown = text::printable(name);
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Err(too_large(&shown));
        }
        let mime = sniff(bytes).ok_or_else(|| wrong_type(&shown))?;
        Ok(Self::new(name, mime, bytes))
    }

    fn new(name: &str, mime: &str, bytes: &[u8]) -> Self {
        let mut h = DefaultHasher::new();
        bytes.hash(&mut h);
        Self {
            name: text::clip(&text::printable(name), 120).to_string(),
            id: format!("img_{:016x}", h.finish()),
            mime: mime.into(),
            data: base64(bytes).into(),
        }
    }

    /// Where the data is stored. `None` when a transcript holds an ID that this
    /// module did not make, which could otherwise name another file.
    fn stored_at(&self, dir: &Path) -> Option<PathBuf> {
        let hex = self.id.strip_prefix("img_")?;
        (hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| dir.join(format!("{}.b64", self.id)))
    }

    pub(crate) fn save(&self, ws: &Workspace, dir: &Path) -> Result<(), String> {
        let path = self.stored_at(dir).ok_or("invalid image id")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        fileio::atomic_write(ws, &path, self.data.as_bytes()).map_err(|e| e.to_string())
    }

    /// Read the data back after a resume. Returns false when it is missing.
    pub(crate) fn restore(&mut self, ws: &Workspace, dir: &Path) -> bool {
        let limit = MAX_IMAGE_BYTES * 4 / 3 + 4;
        let known = ["image/png", "image/jpeg", "image/gif", "image/webp"];
        let data = self
            .stored_at(dir)
            .filter(|_| known.contains(&self.mime.as_str()))
            .and_then(|p| ws.open_file(&p).ok())
            .and_then(|(mut f, _)| fileio::read_limited(&mut f, limit).ok())
            .and_then(|b| String::from_utf8(b).ok())
            .filter(|s| !s.is_empty());
        match data {
            Some(d) => self.data = d.into(),
            None => return false,
        }
        true
    }

    /// The OpenAI-compatible content part.
    pub(crate) fn part(&self) -> Value {
        json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", self.mime, self.data)}})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_comes_from_content_and_size_is_limited() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, data: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, data).unwrap();
            p
        };
        let png = Image::load(&file("a.txt", b"\x89PNG\r\n\x1a\nrest")).unwrap();
        assert_eq!(png.mime, "image/png");
        assert_eq!(
            png.part()["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgpyZXN0"
        );
        assert!(Image::load(&file("secret.png", b"API_KEY=1")).is_err());
        let mut big = b"\xff\xd8\xff".to_vec();
        big.resize(MAX_IMAGE_BYTES as usize + 1, 0);
        assert!(Image::load(&file("big.jpg", &big)).is_err());
        assert!(Image::load(dir.path()).is_err());
        assert!(Image::load(&dir.path().join("missing.png")).is_err());
    }

    #[test]
    fn a_stored_id_cannot_name_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        std::fs::write(dir.path().join("x.b64"), "secret").unwrap();
        let images = ws.root().join("images");
        for id in ["../x", "img_../../../../x", "img_", ""] {
            let v = json!({"name": "a", "id": id, "mime": "image/png"});
            let mut img: Image = serde_json::from_value(v).unwrap();
            assert!(!img.restore(&ws, &images), "{id}");
            assert!(img.save(&ws, &images).is_err());
        }
    }
}
