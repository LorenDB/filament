//! Filament MCP's settings: which apps agents may use, and how.
//!
//! The settings window writes `$XDG_CONFIG_HOME/filamentmcp/config.toml`
//! and every running server reads it before each request, so a switch takes
//! effect at once. Saves replace the file atomically, so a server never
//! reads half of one.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    /// `system`, `light` or `dark`, for the settings window.
    pub theme: String,
    /// Keep a log of the tool calls agents make, for the settings window.
    /// Turning it off keeps what is already logged.
    pub activity_log: bool,
    pub mail: MailSettings,
    pub edit: EditSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MailSettings {
    pub enabled: bool,
    /// Whether tools may log in to IMAP (read-only) to fetch a message's
    /// original source. Off keeps agents to the local cache.
    pub fetch_from_server: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditSettings {
    pub enabled: bool,
    /// Share the files Filament Edit lists as recently opened.
    pub recent_files: bool,
    /// Folders whose Markdown documents agents may read.
    pub folders: Vec<PathBuf>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            theme: "system".to_string(),
            activity_log: true,
            mail: MailSettings::default(),
            edit: EditSettings::default(),
        }
    }
}

impl Default for MailSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            fetch_from_server: true,
        }
    }
}

impl Default for EditSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            recent_files: true,
            folders: Vec::new(),
        }
    }
}

impl McpConfig {
    /// `$XDG_CONFIG_HOME/filamentmcp/config.toml`, else
    /// `~/.config/filamentmcp/config.toml`.
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".config"))
            })
            .unwrap_or_default();
        base.join("filamentmcp/config.toml")
    }

    /// The settings at `path`. A missing file yields the defaults; an
    /// unreadable or unparsable one is an error naming the file.
    pub fn load_from(path: &Path) -> anyhow::Result<Self> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
        };
        toml::from_str(&raw).with_context(|| format!("parsing {}", path.display()))
    }

    /// Writes the settings to `path` through a temporary file in the same
    /// folder, renamed over the old one.
    pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        let dir = path.parent().context("the settings path has no folder")?;
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let raw = toml::to_string_pretty(self)?;
        let tmp = dir.join(format!(".config.toml.{}.tmp", std::process::id()));
        std::fs::write(&tmp, raw).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_the_defaults_and_bad_file_is_an_error() {
        let dir = std::env::temp_dir().join(format!("filament-mcp-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("filamentmcp/config.toml");
        let defaults = McpConfig::load_from(&path).unwrap();
        assert!(defaults.mail.enabled && defaults.mail.fetch_from_server);
        assert!(defaults.edit.enabled && defaults.edit.recent_files);
        assert!(defaults.edit.folders.is_empty());
        assert!(defaults.activity_log);

        let mut cfg = McpConfig::default();
        cfg.mail.enabled = false;
        cfg.edit.folders.push(PathBuf::from("/home/me/notes"));
        cfg.save_to(&path).unwrap();
        assert_eq!(McpConfig::load_from(&path).unwrap(), cfg);
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            leftovers,
            ["config.toml"],
            "no temporary file is left behind"
        );

        // Sections and keys a newer or older build does not know are fine.
        std::fs::write(
            &path,
            "[mail]\nenabled = false\n[calendar]\nenabled = true\n",
        )
        .unwrap();
        let partial = McpConfig::load_from(&path).unwrap();
        assert!(!partial.mail.enabled && partial.mail.fetch_from_server);
        assert!(partial.edit.enabled);
        assert!(
            partial.activity_log,
            "files from before the log still parse"
        );
        std::fs::write(&path, "activity_log = false\n").unwrap();
        assert!(!McpConfig::load_from(&path).unwrap().activity_log);

        std::fs::write(&path, "[mail\n").unwrap();
        let err = format!("{:#}", McpConfig::load_from(&path).unwrap_err());
        assert!(err.contains("parsing"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
