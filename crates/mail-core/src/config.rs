use crate::model::ProviderKind;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum AuthConfig {
    /// Password or App Password stored in the OS keyring (Secret Service / KWallet).
    /// Never stored in plaintext in config.toml.
    Password { username: String },
    /// OAuth 2.0 Authorization Code + PKCE with a localhost loopback redirect.
    /// Refresh tokens are persisted in the OS keyring.
    OAuth2Pkce {
        client_id: String,
        #[serde(default)]
        client_secret: Option<String>,
        #[serde(default = "default_redirect_port")]
        redirect_port: u16,
    },
}

fn default_redirect_port() -> u16 {
    0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    pub id: String,
    pub label: String,
    pub email: String,
    pub provider: ProviderKind,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub auth: AuthConfig,
}

impl AccountConfig {
    pub fn purelymail_preset(id: impl Into<String>, email: impl Into<String>) -> Self {
        let email = email.into();
        Self {
            id: id.into(),
            label: "Purelymail".to_string(),
            email: email.clone(),
            provider: ProviderKind::Purelymail,
            imap_host: "imap.purelymail.com".to_string(),
            imap_port: 993,
            smtp_host: "smtp.purelymail.com".to_string(),
            smtp_port: 465,
            auth: AuthConfig::Password { username: email },
        }
    }

    pub fn gmail_preset(
        id: impl Into<String>,
        email: impl Into<String>,
        client_id: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: "Gmail".to_string(),
            email: email.into(),
            provider: ProviderKind::Gmail,
            imap_host: "imap.gmail.com".to_string(),
            imap_port: 993,
            smtp_host: "smtp.gmail.com".to_string(),
            smtp_port: 465,
            auth: AuthConfig::OAuth2Pkce {
                client_id: client_id.into(),
                client_secret: None,
                redirect_port: 0,
            },
        }
    }

    pub fn outlook_preset(
        id: impl Into<String>,
        email: impl Into<String>,
        client_id: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: "Outlook".to_string(),
            email: email.into(),
            provider: ProviderKind::Outlook,
            imap_host: "outlook.office365.com".to_string(),
            imap_port: 993,
            smtp_host: "smtp-mail.outlook.com".to_string(),
            smtp_port: 587,
            auth: AuthConfig::OAuth2Pkce {
                client_id: client_id.into(),
                client_secret: None,
                redirect_port: 0,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_braille_mode")]
    pub braille_mode: String,
    #[serde(default)]
    pub compact_list: bool,
    #[serde(default = "default_true")]
    pub prefer_html: bool,
    #[serde(default = "default_true")]
    pub html_paper_bg: bool,
    #[serde(default = "default_true")]
    pub block_remote_images: bool,
    #[serde(default = "default_sync_limit")]
    pub initial_sync_limit: usize,
    #[serde(default)]
    pub accounts: Vec<AccountConfig>,
}

fn default_theme() -> String {
    "dark".to_string()
}

fn default_braille_mode() -> String {
    "animated".to_string()
}

fn default_true() -> bool {
    true
}

fn default_sync_limit() -> usize {
    35
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            braille_mode: default_braille_mode(),
            compact_list: false,
            prefer_html: true,
            html_paper_bg: true,
            block_remote_images: true,
            initial_sync_limit: default_sync_limit(),
            accounts: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("filamentmail/config.toml");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home).join(".config/filamentmail/config.toml");
        }
        PathBuf::from("filamentmail.toml")
    }

    pub fn load_or_default() -> anyhow::Result<Self> {
        let path = Self::config_path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(&path)?;
        Ok(toml::from_str(&raw)?)
    }

    pub fn save(&self) -> anyhow::Result<PathBuf> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let raw = toml::to_string_pretty(self)?;
        std::fs::write(&path, raw)?;
        Ok(path)
    }
}
