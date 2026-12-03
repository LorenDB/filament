//! What Filament Edit had open, so the next launch can pick up where the
//! last one left off: the documents (in order, with the caret and scroll
//! position of each), the active one, and the folders in the sidebar.
//! Untitled documents are listed by the key of their recovery snapshot
//! ([`crate::recovery`]), which holds their text.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// Index in `documents` of the document that was showing.
    pub active: usize,
    /// Open documents, in sidebar order.
    pub documents: Vec<SessionDocument>,
    /// Folders open in the sidebar.
    pub folders: Vec<SessionFolder>,
    /// Subfolders expanded in the sidebar's trees.
    pub expanded_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionDocument {
    /// The document's file; `None` for an untitled document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// For an untitled document, the recovery snapshot holding its text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_key: Option<String>,
    /// The selection, as byte offsets: the caret, and where the selection
    /// started (the same as the caret when nothing is selected).
    pub cursor: usize,
    pub anchor: usize,
    /// How far the document was scrolled down, in pixels.
    pub scroll_y: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionFolder {
    pub path: PathBuf,
    pub expanded: bool,
}

impl Session {
    /// `session.toml` in [`crate::config::state_dir`].
    pub fn path() -> Option<PathBuf> {
        Some(crate::config::state_dir()?.join("session.toml"))
    }

    /// The session saved at `path`, or `None` when there is none or it
    /// cannot be read (a session is a convenience, not worth an error).
    pub fn load_from(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let mut session: Self = toml::from_str(&raw).ok()?;
        for doc in &mut session.documents {
            if !doc.scroll_y.is_finite() || doc.scroll_y < 0.0 {
                doc.scroll_y = 0.0;
            }
        }
        Some(session)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Writes the session to `path` atomically, creating its folder.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        write_creating_dir(path, self.to_toml().as_bytes())
    }
}

/// [`crate::files::write_atomic`], creating the folder first.
pub(crate) fn write_creating_dir(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::files::write_atomic(path, bytes)
}

/// `offset` moved back onto a character boundary of `text`, and no further
/// than its end: a saved caret position is only a byte count, and the file
/// may have changed since it was saved.
pub fn clamp_offset(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "md-core-session-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("state/session.toml")
    }

    #[test]
    fn round_trip() {
        let path = temp_path("roundtrip");
        let session = Session {
            active: 1,
            documents: vec![
                SessionDocument {
                    path: Some(PathBuf::from("/notes/a.md")),
                    cursor: 12,
                    anchor: 4,
                    scroll_y: 340.5,
                    ..Default::default()
                },
                SessionDocument {
                    recovery_key: Some("1733150000000-42-3".into()),
                    ..Default::default()
                },
            ],
            folders: vec![SessionFolder {
                path: PathBuf::from("/notes"),
                expanded: true,
            }],
            expanded_dirs: vec![PathBuf::from("/notes/posts")],
        };
        session.save_to(&path).unwrap();
        assert_eq!(Session::load_from(&path), Some(session));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn missing_or_broken_session_is_none() {
        let path = temp_path("broken");
        assert_eq!(Session::load_from(&path), None);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "active = [").unwrap();
        assert_eq!(Session::load_from(&path), None);
        // Unknown and missing keys are fine; a bad scroll position is reset.
        std::fs::write(
            &path,
            "future = 1\n[[documents]]\npath = \"/a.md\"\nscroll_y = -5.0\n",
        )
        .unwrap();
        let session = Session::load_from(&path).unwrap();
        assert_eq!(session.documents[0].scroll_y, 0.0);
        assert_eq!(session.documents[0].cursor, 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn offsets_are_clamped_to_char_boundaries() {
        let text = "aé b";
        assert_eq!(clamp_offset(text, 0), 0);
        assert_eq!(clamp_offset(text, 2), 1);
        assert_eq!(clamp_offset(text, 3), 3);
        assert_eq!(clamp_offset(text, 99), text.len());
    }
}
