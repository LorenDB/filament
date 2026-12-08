//! Filament Wallpapers' settings: the theme, the size wallpapers are made
//! at, where they were saved last, and the recipe on screen, so the app
//! opens where it was left. `$XDG_CONFIG_HOME/filamentwallpapers/config.toml`
//! (`%APPDATA%` on Windows).

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use wallpaper_core::Recipe;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// `WxH`, or empty for the screen's size.
    pub size: String,
    /// Where wallpapers and recipes were saved last.
    pub folder: Option<PathBuf>,
    pub recipe: Option<Recipe>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: "system".to_string(),
            size: String::new(),
            folder: None,
            recipe: None,
        }
    }
}

/// `$XDG_DATA_HOME/filamentwallpapers` (`%LOCALAPPDATA%` on Windows), where
/// wallpapers set through the desktop are kept.
pub fn data_dir() -> PathBuf {
    filament_dirs::data_home()
        .unwrap_or_else(std::env::temp_dir)
        .join("filamentwallpapers")
}

/// The pictures folder, where the save dialog starts the first time.
pub fn pictures_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(dir) = known_pictures_folder().filter(|d| d.is_dir()) {
        return Some(dir);
    }
    let home = filament_dirs::home()?;
    let pictures = home.join("Pictures");
    Some(if pictures.is_dir() { pictures } else { home })
}

/// Windows' Pictures folder, wherever it is: OneDrive's folder backup moves
/// it out of `%USERPROFILE%`, and so can the folder's own Location tab.
#[cfg(windows)]
fn known_pictures_folder() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

    // SAFETY: on success the path is a NUL-terminated string the shell
    // allocated; it is copied, then freed once with `CoTaskMemFree`.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        let dir = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0 as *const _));
        Some(dir)
    }
}

impl Config {
    pub fn path() -> PathBuf {
        filament_dirs::config_home()
            .unwrap_or_else(std::env::temp_dir)
            .join("filamentwallpapers")
            .join("config.toml")
    }

    /// The settings at `path`; defaults when there are none yet or they
    /// cannot be read (they are rewritten on the next save).
    pub fn load_from(path: &Path) -> Config {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str::<Config>(&text).ok())
            .map(|mut c| {
                c.recipe = c.recipe.map(Recipe::sanitized);
                c
            })
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        let dir = path.parent().context("settings path has no folder")?;
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let text = toml::to_string_pretty(self)?;
        let tmp = dir.join(format!(".config.toml.{}.tmp", std::process::id()));
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_survive_damage() {
        let dir =
            std::env::temp_dir().join(format!("filamentwallpapers-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        assert_eq!(Config::load_from(&path), Config::default());
        let config = Config {
            theme: "dark".to_string(),
            size: "2560x1440".to_string(),
            folder: Some(PathBuf::from("/tmp/walls")),
            recipe: Recipe::preset("nova"),
        };
        config.save_to(&path).unwrap();
        assert_eq!(Config::load_from(&path), config);
        std::fs::write(&path, "theme = [").unwrap();
        assert_eq!(Config::load_from(&path), Config::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
