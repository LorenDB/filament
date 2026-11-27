//! Window size and maximized state, restored at the next launch.
//!
//! Kept apart from `config.toml`: it changes on every resize, and rewriting the
//! user's settings file (and its `.bak`) for that would bury real edits.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Smallest size a saved window is restored at, so a bad file cannot open a
/// sliver of a window.
pub const MIN_WINDOW_WIDTH: f32 = 640.0;
pub const MIN_WINDOW_HEIGHT: f32 = 400.0;

/// `$XDG_STATE_HOME/filamentmail`, else `~/.local/state/filamentmail`;
/// `None` when neither variable is set.
pub fn state_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME")
        && !xdg.trim().is_empty()
    {
        return Some(PathBuf::from(xdg).join("filamentmail"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return Some(PathBuf::from(home).join(".local/state/filamentmail"));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    /// Size of the window when not maximized, in logical pixels.
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowState {
    /// `$XDG_STATE_HOME/filamentmail/window.toml`, else
    /// `~/.local/state/filamentmail/window.toml`.
    pub fn path() -> PathBuf {
        state_dir().map_or_else(
            || PathBuf::from("filamentmail-window.toml"),
            |dir| dir.join("window.toml"),
        )
    }

    /// The saved state, or `None` when there is none or it cannot be read.
    pub fn load() -> Option<Self> {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let state: Self = toml::from_str(&raw).ok()?;
        state.sanitized()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }

    /// Writes through a temp file and a rename, so a crash mid-write leaves the
    /// previous state in place.
    pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let raw = toml::to_string(self)?;
        let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(format!(".tmp-{}", std::process::id()));
        let tmp = path.with_file_name(tmp_name);
        let written = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(raw.as_bytes()));
        if let Err(err) = written.and_then(|()| std::fs::rename(&tmp, path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err).with_context(|| format!("writing {}", path.display()));
        }
        Ok(())
    }

    /// Rejects non-finite sizes and raises tiny ones to the minimum.
    fn sanitized(self) -> Option<Self> {
        if !self.width.is_finite() || !self.height.is_finite() {
            return None;
        }
        Some(Self {
            width: self.width.max(MIN_WINDOW_WIDTH),
            height: self.height.max(MIN_WINDOW_HEIGHT),
            maximized: self.maximized,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch_dir() -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "filamentmail-ui-state-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn round_trips_and_leaves_no_temp_file() {
        let dir = scratch_dir();
        let path = dir.join("nested/window.toml");
        let state = WindowState {
            width: 1500.0,
            height: 920.0,
            maximized: true,
        };
        state.save_to(&path).unwrap();
        assert_eq!(WindowState::load_from(&path), Some(state));
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["window.toml".to_string()]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_broken_or_tiny_files_are_handled() {
        let dir = scratch_dir();
        let path = dir.join("window.toml");
        assert_eq!(WindowState::load_from(&path), None);

        std::fs::write(&path, "width = \"wide\"").unwrap();
        assert_eq!(WindowState::load_from(&path), None);

        std::fs::write(&path, "width = 10.0\nheight = 5.0\n").unwrap();
        assert_eq!(
            WindowState::load_from(&path),
            Some(WindowState {
                width: MIN_WINDOW_WIDTH,
                height: MIN_WINDOW_HEIGHT,
                maximized: false,
            })
        );

        std::fs::write(&path, "width = nan\nheight = 800.0\n").unwrap();
        assert_eq!(WindowState::load_from(&path), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
