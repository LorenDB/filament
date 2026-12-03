//! Filament Wallpapers' settings: the theme, the size wallpapers are made
//! at, where they were saved last, and the recipe on screen, so the app
//! opens where it was left. `$XDG_CONFIG_HOME/filamentwallpapers/config.toml`.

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

fn xdg_dir(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(fallback))
        })
}

/// `$XDG_DATA_HOME/filamentwallpapers`, where wallpapers set through the
/// desktop are kept.
pub fn data_dir() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", ".local/share")
        .unwrap_or_else(std::env::temp_dir)
        .join("filamentwallpapers")
}

/// The pictures folder, where the save dialog starts the first time.
pub fn pictures_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let pictures = home.join("Pictures");
    Some(if pictures.is_dir() { pictures } else { home })
}

impl Config {
    pub fn path() -> PathBuf {
        xdg_dir("XDG_CONFIG_HOME", ".config")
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
