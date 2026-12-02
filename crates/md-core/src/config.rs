use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
        }
    }
}

impl EditorConfig {
    pub fn config_dir() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("filamentedit"))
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

    /// The config at `path`, or the defaults when it is missing or unreadable.
    pub fn load_from(path: &std::path::Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        toml::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(raw) = toml::to_string_pretty(self) {
            let _ = std::fs::write(path, raw);
        }
    }

    pub fn push_recent(&mut self, path: PathBuf) {
        self.recent_files.retain(|p| p != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(12);
    }
}
