//! Window size and maximized state, restored at the next launch.
//!
//! Kept apart from `config.toml`: it changes on every resize, and rewriting the
//! user's settings file (and its `.bak`) for that would bury real edits.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Smallest size a saved window is restored at, so a bad file cannot open a
/// sliver of a window. Also the window's minimum size: the phone layout fits a
/// phone held upright (360 wide) or on its side (294 tall under a Linux phone
/// shell's bars).
pub const MIN_WINDOW_WIDTH: f32 = 360.0;
pub const MIN_WINDOW_HEIGHT: f32 = 294.0;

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
        write_atomic(path, &toml::to_string(self)?)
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

/// Writes `contents` to `path` through a temp file and a rename.
pub(crate) fn write_atomic(path: &Path, contents: &str) -> anyhow::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(format!(".tmp-{}", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let written = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(contents.as_bytes()));
    if let Err(err) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("writing {}", path.display()));
    }
    Ok(())
}

/// Widths of the folder rail and thread list, and whether the rail is collapsed.
/// A width of `None` means "use the layout's default for the window width".
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PaneState {
    #[serde(default)]
    pub rail_width: Option<f32>,
    #[serde(default)]
    pub list_width: Option<f32>,
    #[serde(default)]
    pub rail_collapsed: bool,
}

impl PaneState {
    /// `$XDG_STATE_HOME/filamentmail/panes.toml`, else
    /// `~/.local/state/filamentmail/panes.toml`.
    pub fn path() -> PathBuf {
        state_dir().map_or_else(
            || PathBuf::from("filamentmail-panes.toml"),
            |dir| dir.join("panes.toml"),
        )
    }

    /// The saved state, or the default when there is none or it cannot be read.
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str::<Self>(&raw).ok())
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        write_atomic(path, &toml::to_string(self)?)
    }

    /// Drops widths that are not finite or are absurdly small.
    fn sanitized(self) -> Self {
        let ok = |w: Option<f32>| w.filter(|w| w.is_finite() && *w >= 80.0);
        Self {
            rail_width: ok(self.rail_width),
            list_width: ok(self.list_width),
            rail_collapsed: self.rail_collapsed,
        }
    }
}

/// Searches run lately, newest first, offered under the empty search box.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentSearches {
    #[serde(default)]
    pub searches: Vec<String>,
}

impl RecentSearches {
    /// How many are kept.
    pub const MAX: usize = 8;

    /// `$XDG_STATE_HOME/filamentmail/searches.toml`, else
    /// `~/.local/state/filamentmail/searches.toml`.
    pub fn path() -> PathBuf {
        state_dir().map_or_else(
            || PathBuf::from("filamentmail-searches.toml"),
            |dir| dir.join("searches.toml"),
        )
    }

    /// The saved list, or an empty one when there is none or it cannot be read.
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Self {
        let mut loaded: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str(&raw).ok())
            .unwrap_or_default();
        loaded.searches.retain(|s| !s.trim().is_empty());
        loaded.searches.truncate(Self::MAX);
        loaded
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        write_atomic(path, &toml::to_string(self)?)
    }

    /// Puts `query` first, dropping an earlier copy and the oldest beyond
    /// [`Self::MAX`]. Returns whether the list changed.
    pub fn remember(&mut self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() || self.searches.first().is_some_and(|s| s == query) {
            return false;
        }
        self.searches.retain(|s| s != query);
        self.searches.insert(0, query.to_string());
        self.searches.truncate(Self::MAX);
        true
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
    #[test]
    fn pane_state_round_trips_and_drops_bad_widths() {
        let dir = scratch_dir();
        let path = dir.join("panes.toml");
        assert_eq!(PaneState::load_from(&path), PaneState::default());

        let state = PaneState {
            rail_width: Some(260.0),
            list_width: Some(410.0),
            rail_collapsed: true,
        };
        state.save_to(&path).unwrap();
        assert_eq!(PaneState::load_from(&path), state);

        std::fs::write(&path, "rail_width = nan\nlist_width = 5.0\nrail_collapsed = true\n").unwrap();
        assert_eq!(
            PaneState::load_from(&path),
            PaneState {
                rail_width: None,
                list_width: None,
                rail_collapsed: true,
            }
        );
        std::fs::write(&path, "rail_width = \"wide\"").unwrap();
        assert_eq!(PaneState::load_from(&path), PaneState::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recent_searches_keep_the_newest_once() {
        let dir = scratch_dir();
        let path = dir.join("searches.toml");
        assert_eq!(RecentSearches::load_from(&path), RecentSearches::default());

        let mut recent = RecentSearches::default();
        assert!(recent.remember(" from:alex "));
        assert!(!recent.remember("from:alex"), "already first");
        assert!(!recent.remember("   "));
        assert!(recent.remember("invoice"));
        assert!(recent.remember("from:alex"));
        assert_eq!(recent.searches, vec!["from:alex", "invoice"]);
        for i in 0..10 {
            recent.remember(&format!("q{i}"));
        }
        assert_eq!(recent.searches.len(), RecentSearches::MAX);
        assert_eq!(recent.searches[0], "q9");

        recent.save_to(&path).unwrap();
        assert_eq!(RecentSearches::load_from(&path), recent);
        std::fs::write(&path, "searches = 3").unwrap();
        assert_eq!(RecentSearches::load_from(&path), RecentSearches::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
