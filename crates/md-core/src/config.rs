use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorConfig {
    pub theme: String,
    pub zoom_percent: u16,
    pub sidebar_open: bool,
    pub focus_mode: bool,
    pub recent_files: Vec<PathBuf>,
    pub window_width: Option<f32>,
    pub window_height: Option<f32>,
    pub window_maximized: bool,
    pub spell_check: bool,
    /// Hunspell dictionary name such as `en_GB`. Unset follows the locale.
    pub spell_language: Option<String>,
    /// Reopen the last session's documents and folders when started without
    /// files to open.
    pub restore_session: bool,
    /// Where pasted and dropped images go: a folder relative to the
    /// document (`images`, `../assets`), or empty for the document's own.
    pub pasted_images_folder: String,
    /// Why the file could not be read, when it exists but is unreadable or
    /// invalid. Such a config holds the defaults and is never saved, so the
    /// person's file is left for them to fix.
    #[serde(skip)]
    load_error: Option<String>,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            theme: "system".to_string(),
            zoom_percent: 100,
            sidebar_open: true,
            focus_mode: false,
            recent_files: Vec::new(),
            window_width: None,
            window_height: None,
            window_maximized: false,
            spell_check: true,
            spell_language: None,
            restore_session: true,
            pasted_images_folder: crate::images::DEFAULT_IMAGES_FOLDER.to_string(),
            load_error: None,
        }
    }
}

/// `$XDG_CONFIG_HOME/<name>`, else `~/.config/<name>`.
fn xdg_dir(var: &str, fallback: &str, name: &str) -> Option<PathBuf> {
    let base = std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(fallback)))?;
    Some(base.join(name))
}

/// Where Edit keeps what is not a setting: the last session and copies of
/// unsaved text (`$XDG_STATE_HOME/filamentedit`, else
/// `~/.local/state/filamentedit`).
pub fn state_dir() -> Option<PathBuf> {
    xdg_dir("XDG_STATE_HOME", ".local/state", "filamentedit")
}

impl EditorConfig {
    pub fn config_dir() -> Option<PathBuf> {
        xdg_dir("XDG_CONFIG_HOME", ".config", "filamentedit")
    }

    pub fn config_path() -> Option<PathBuf> {
        Some(Self::config_dir()?.join("config.toml"))
    }

    pub fn load() -> Self {
        match Self::config_path() {
            Some(path) => Self::load_from(&path),
            None => Self::default(),
        }
    }

    /// The config at `path`; the defaults when it is missing. When it exists
    /// but cannot be read or parsed, the defaults with
    /// [`EditorConfig::load_error`] set.
    pub fn load_from(path: &Path) -> Self {
        Self::read(path).unwrap_or_else(|err| Self {
            load_error: Some(err),
            ..Self::default()
        })
    }

    /// The config at `path` (the defaults when there is no such file), or
    /// why it could not be read.
    pub fn read(path: &Path) -> Result<Self, String> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err.to_string()),
        };
        toml::from_str(&raw).map_err(|err| describe_toml_error(&raw, &err))
    }

    /// Why the settings file could not be read, if it could not.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// Saves to [`EditorConfig::config_path`]. See [`EditorConfig::save_to`].
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = Self::config_path() else {
            return Ok(());
        };
        self.save_to(&path)
    }

    /// Writes the config to `path` atomically. Refuses, leaving the file as
    /// it is, when this config stands in for a file that could not be read.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(err) = &self.load_error {
            return Err(std::io::Error::other(format!(
                "{} was not read ({err}), so it is left as it is",
                path.display()
            )));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let raw = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::files::write_atomic(path, raw.as_bytes())
    }

    pub fn push_recent(&mut self, path: PathBuf) {
        self.recent_files.retain(|p| p != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(12);
    }
}

/// A one-line description of a TOML error: where it is, and what is wrong.
fn describe_toml_error(raw: &str, err: &toml::de::Error) -> String {
    let message = err.message().trim();
    match err.span() {
        Some(span) => {
            let before = &raw[..span.start.min(raw.len())];
            let line = before.matches('\n').count() + 1;
            format!("line {line}: {message}")
        }
        None => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "md-core-config-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_file_gives_defaults_that_can_be_saved() {
        let tmp = TempDir::new("missing");
        let path = tmp.0.join("sub/config.toml");
        let config = EditorConfig::load_from(&path);
        assert!(config.load_error().is_none());
        assert!(config.restore_session);
        config.save_to(&path).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn round_trip_keeps_settings_and_fills_in_new_ones() {
        let tmp = TempDir::new("roundtrip");
        let path = tmp.0.join("config.toml");
        // A file from before `restore_session` existed.
        std::fs::write(&path, "theme = \"dark\"\nzoom_percent = 120\n").unwrap();
        let mut config = EditorConfig::load_from(&path);
        assert_eq!(config.theme, "dark");
        assert_eq!(config.zoom_percent, 120);
        assert!(config.restore_session);
        assert_eq!(config.pasted_images_folder, "images");
        config.restore_session = false;
        config.pasted_images_folder = "../assets".to_string();
        config.push_recent(PathBuf::from("/notes/a.md"));
        config.save_to(&path).unwrap();
        let again = EditorConfig::load_from(&path);
        assert!(!again.restore_session);
        assert_eq!(again.recent_files, vec![PathBuf::from("/notes/a.md")]);
        assert_eq!(again.theme, "dark");
        assert_eq!(again.pasted_images_folder, "../assets");
    }

    #[test]
    fn invalid_file_is_reported_and_never_overwritten() {
        let tmp = TempDir::new("invalid");
        let path = tmp.0.join("config.toml");
        let raw = "theme = \"dark\"\nzoom_percent = \"big\n";
        std::fs::write(&path, raw).unwrap();
        let mut config = EditorConfig::load_from(&path);
        let err = config.load_error().unwrap().to_string();
        assert!(err.starts_with("line 2:"), "{err}");
        // The defaults are used, and saving them is refused.
        assert_eq!(config.theme, "system");
        config.zoom_percent = 90;
        assert!(config.save_to(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);

        // A value of the wrong type is an error too, not a silent reset.
        std::fs::write(&path, "zoom_percent = \"big\"\n").unwrap();
        assert!(EditorConfig::read(&path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_file_is_an_error() {
        let tmp = TempDir::new("unreadable");
        // A folder where the file should be cannot be read as one.
        let path = tmp.0.join("config.toml");
        std::fs::create_dir_all(&path).unwrap();
        assert!(EditorConfig::load_from(&path).load_error().is_some());
    }
}
