use crate::identity::Identity;
use crate::model::ProviderKind;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum AuthConfig {
    /// Password or App Password stored in the OS keyring (Secret Service / KWallet).
    /// Never stored in plaintext in config.toml.
    Password { username: String },
    /// OAuth 2.0 Authorization Code (no mailbox password).
    /// Gmail and Outlook use this flow only. An empty `client_id` borrows
    /// the desktop client KMail publishes; a different id keeps the public
    /// PKCE loopback. `client_secret` is optional and is not written for
    /// the borrowed Google client (that secret stays in the binary).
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
    /// Human name shown to recipients in the From header ("Name <addr>").
    /// `None` (or blank) sends from the bare address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Text added to the end of new messages and replies written from this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Other addresses this account sends from (aliases). The account's own
    /// `email`, `display_name` and `signature` stay its main address; see
    /// `crate::identity`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identities: Vec<Identity>,
}

impl AccountConfig {
    /// The signature to add to a new message, trimmed, or `None` when unset or blank.
    pub fn signature_text(&self) -> Option<&str> {
        self.signature.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    /// The trimmed display name, or `None` when unset or blank.
    pub fn sender_name(&self) -> Option<&str> {
        self.display_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
    }

    /// Human-readable From value: `Name <addr>` when a display name is set,
    /// otherwise the bare address. (The SMTP path builds a properly encoded
    /// lettre `Mailbox` from the same parts; this is for UI and local copies.)
    pub fn from_display(&self) -> String {
        match self.sender_name() {
            Some(name) => format!("{name} <{}>", self.email),
            None => self.email.clone(),
        }
    }

    /// Whether the provider files a copy of SMTP-submitted mail into Sent by
    /// itself. When false, the client must IMAP APPEND its own Sent copy.
    pub fn server_saves_sent_copy(&self) -> bool {
        matches!(self.provider, ProviderKind::Gmail | ProviderKind::Outlook)
    }

    /// Password IMAP/SMTP account. Hosts are placeholders until server lookup
    /// or the account form fills them in.
    pub fn imap_preset(id: impl Into<String>, email: impl Into<String>) -> Self {
        let email = email.into();
        let label = email
            .rsplit_once('@')
            .map(|(_, domain)| domain.trim().to_string())
            .filter(|domain| !domain.is_empty())
            .unwrap_or_else(|| "IMAP".to_string());
        Self {
            id: id.into(),
            label,
            email: email.clone(),
            provider: ProviderKind::Imap,
            imap_host: String::new(),
            imap_port: 993,
            smtp_host: String::new(),
            smtp_port: 465,
            auth: AuthConfig::Password { username: email },
            display_name: None,
            signature: None,
            identities: Vec::new(),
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
            display_name: None,
            signature: None,
            identities: Vec::new(),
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
            display_name: None,
            signature: None,
            identities: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_zoom")]
    pub zoom: u16,
    #[serde(default = "default_braille_mode")]
    pub braille_mode: String,
    #[serde(default)]
    pub compact_list: bool,
    /// 24-hour or 12-hour times, or the system's choice.
    #[serde(default)]
    pub clock: crate::when::ClockSetting,
    /// Animation: `system` follows the desktop's reduced-motion setting,
    /// `reduced` always holds things still, `full` always animates.
    #[serde(default = "default_motion")]
    pub motion: String,
    #[serde(default = "default_true")]
    pub prefer_html: bool,
    #[serde(default = "default_true")]
    pub html_paper_bg: bool,
    #[serde(default = "default_true")]
    pub block_remote_images: bool,
    #[serde(default = "default_sync_limit")]
    pub initial_sync_limit: usize,
    /// Whether shortcuts on a bare letter, digit or symbol key (J, E, #, /) fire.
    /// Off, only shortcuts with Ctrl/Alt/Super and named keys (arrows, Delete) work.
    #[serde(default = "default_true")]
    pub single_key_shortcuts: bool,
    /// Shortcut overrides, by command id. Each value lists key bindings such as
    /// `"e"`, `"shift-r"` or `"ctrl-k"`; an empty list turns that shortcut off.
    /// Commands not listed keep their default keys.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcuts: BTreeMap<String, Vec<String>>,
    /// A desktop notification for new Inbox mail while the window isn't focused.
    #[serde(default = "default_true")]
    pub notify_new_mail: bool,
    /// What a notification shows: `full` (sender, subject and the first line),
    /// `sender` (sender and subject) or `hidden` (just that there is new mail).
    #[serde(default = "default_notification_text")]
    pub notification_text: String,
    /// Show the Inbox's unread count on the app's launcher icon (taskbar or dock).
    #[serde(default = "default_true")]
    pub badge_unread: bool,
    /// Closing the window keeps the app running in the tray, still checking mail.
    #[serde(default)]
    pub close_to_tray: bool,
    /// Start with only the tray icon; the window opens from the tray.
    #[serde(default)]
    pub start_in_tray: bool,
    /// Start the app when the user logs in.
    #[serde(default)]
    pub start_at_login: bool,
    /// Seconds a sent message is held so Send can be undone; 0 sends at once.
    #[serde(default = "default_undo_send")]
    pub undo_send_seconds: u32,
    /// Ask before sending a message that mentions an attachment but has none.
    #[serde(default = "default_true")]
    pub remind_attachments: bool,
    /// When opening a conversation marks it read: 0 at once, a positive number of
    /// seconds after it has stayed open that long, -1 never (only by hand).
    #[serde(default)]
    pub mark_read_delay: i32,
    /// What swiping a conversation in the list to the left does: `archive`,
    /// `delete`, `read` (mark read or unread), `flag` or `none`.
    #[serde(default = "default_swipe_left")]
    pub swipe_left: String,
    /// What swiping a conversation to the right does; the same choices.
    #[serde(default = "default_swipe_right")]
    pub swipe_right: String,
    /// Sender addresses whose remote images load without asking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_image_senders: Vec<String>,
    #[serde(default)]
    pub accounts: Vec<AccountConfig>,
    /// Set when the on-disk config could not be loaded. A read-only config
    /// refuses to save, so a broken file is never overwritten by defaults.
    #[serde(skip)]
    read_only_reason: Option<String>,
}

fn default_theme() -> String {
    "system".to_string()
}

fn default_zoom() -> u16 {
    100
}

fn default_braille_mode() -> String {
    "animated".to_string()
}

fn default_motion() -> String {
    "system".to_string()
}

fn default_notification_text() -> String {
    "full".to_string()
}

fn default_true() -> bool {
    true
}

fn default_sync_limit() -> usize {
    50
}

fn default_undo_send() -> u32 {
    5
}

fn default_swipe_left() -> String {
    "archive".to_string()
}

fn default_swipe_right() -> String {
    "read".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            zoom: default_zoom(),
            braille_mode: default_braille_mode(),
            compact_list: false,
            clock: crate::when::ClockSetting::System,
            motion: default_motion(),
            prefer_html: true,
            html_paper_bg: true,
            block_remote_images: true,
            initial_sync_limit: default_sync_limit(),
            single_key_shortcuts: true,
            shortcuts: BTreeMap::new(),
            notify_new_mail: true,
            notification_text: default_notification_text(),
            badge_unread: true,
            close_to_tray: false,
            start_in_tray: false,
            start_at_login: false,
            undo_send_seconds: default_undo_send(),
            remind_attachments: true,
            mark_read_delay: 0,
            swipe_left: default_swipe_left(),
            swipe_right: default_swipe_right(),
            trusted_image_senders: Vec::new(),
            accounts: Vec::new(),
            read_only_reason: None,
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

    /// Loads the config from the default path. A missing file yields the
    /// defaults; an unreadable or unparsable file is an error naming the file.
    pub fn load_or_default() -> anyhow::Result<Self> {
        Self::load_from(&Self::config_path())
    }

    /// Loads the config at `path`. A missing file yields the defaults; an
    /// unreadable or unparsable file is an error naming the file.
    pub fn load_from(path: &Path) -> anyhow::Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut cfg: Self =
            toml::from_str(&raw).with_context(|| format!("parsing {}", path.display()))?;
        // 35 was the old default, and matches none of the choices Settings offers.
        if cfg.initial_sync_limit == 35 {
            cfg.initial_sync_limit = default_sync_limit();
        }
        Ok(cfg)
    }

    /// Loads the config at `path`, falling back to read-only defaults when
    /// the file exists but cannot be loaded. The second value is the
    /// user-facing error message in that case.
    pub fn load_or_read_only_default(path: &Path) -> (Self, Option<String>) {
        match Self::load_from(path) {
            Ok(cfg) => (cfg, None),
            Err(err) => {
                let msg = format!("{err:#}");
                (Self::read_only_default(msg.clone()), Some(msg))
            }
        }
    }

    /// Default settings that refuse to be saved (see [`AppConfig::save`]).
    pub fn read_only_default(reason: impl Into<String>) -> Self {
        Self {
            read_only_reason: Some(reason.into()),
            ..Self::default()
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only_reason.is_some()
    }

    pub fn read_only_reason(&self) -> Option<&str> {
        self.read_only_reason.as_deref()
    }

    /// Saves to the default config path. See [`AppConfig::save_to`].
    pub fn save(&self) -> anyhow::Result<PathBuf> {
        let path = Self::config_path();
        self.save_to(&path)?;
        Ok(path)
    }

    /// Atomically writes the config to `path`: the TOML goes to a temp file
    /// in the same directory, is fsynced, and is renamed over the target.
    /// The previous file (if any) is kept as `<name>.bak`. Fails without
    /// touching the disk when this config is read-only.
    pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(reason) = &self.read_only_reason {
            anyhow::bail!(
                "settings not saved: {} could not be loaded ({reason})",
                path.display()
            );
        }
        let raw = toml::to_string_pretty(self)?;
        atomic_write_with_backup(path, raw.as_bytes())
    }
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "config.toml".into());
    name.push(suffix);
    path.with_file_name(name)
}

fn atomic_write_with_backup(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;

    let tmp = sibling_path(path, &format!(".tmp-{}", std::process::id()));
    let write_tmp = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()
    };
    if let Err(err) = write_tmp() {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("writing {}", tmp.display()));
    }

    // Best effort: a stale or unwritable .bak must not block saving settings.
    if path.exists() {
        let _ = std::fs::copy(path, sibling_path(path, ".bak"));
    }

    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("replacing {}", path.display()));
    }
    // Persist the rename itself (directory entry) where the platform allows.
    if let Ok(d) = std::fs::File::open(&dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn old_default_sync_limit_becomes_a_listed_choice() {
        let dir = std::env::temp_dir().join(format!("fm-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "initial_sync_limit = 35\n").unwrap();
        let cfg = super::AppConfig::load_from(&path).unwrap();
        assert_eq!(cfg.initial_sync_limit, 50);
        assert_eq!(cfg.undo_send_seconds, 5);
        assert_eq!((cfg.swipe_left.as_str(), cfg.swipe_right.as_str()), ("archive", "read"));
        let _ = std::fs::remove_dir_all(dir);
    }

    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch_dir() -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "filamentmail-cfg-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample() -> AppConfig {
        let mut cfg = AppConfig::default();
        let mut acc = AccountConfig::imap_preset("me", "me@example.com");
        acc.imap_host = "imap.example.com".to_string();
        acc.smtp_host = "smtp.example.com".to_string();
        acc.display_name = Some("Ada Lovelace".to_string());
        cfg.accounts.push(acc);
        cfg
    }

    #[test]
    fn missing_file_loads_defaults() {
        let dir = scratch_dir();
        let cfg = AppConfig::load_from(&dir.join("config.toml")).unwrap();
        assert_eq!(cfg, AppConfig::default());
        assert!(!cfg.is_read_only());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = scratch_dir();
        let path = dir.join("sub/config.toml");
        let cfg = sample();
        cfg.save_to(&path).unwrap();
        let loaded = AppConfig::load_from(&path).unwrap();
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.accounts[0].display_name.as_deref(), Some("Ada Lovelace"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parse_error_is_reported_with_path() {
        let dir = scratch_dir();
        let path = dir.join("config.toml");
        std::fs::write(&path, "theme = \"dark\"\naccounts = 7\n").unwrap();
        let err = AppConfig::load_from(&path).unwrap_err();
        assert!(format!("{err:#}").contains("config.toml"), "{err:#}");

        let (cfg, msg) = AppConfig::load_or_read_only_default(&path);
        assert!(cfg.is_read_only());
        assert!(msg.unwrap().contains("config.toml"));
        assert!(cfg.accounts.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn read_only_config_refuses_to_save_and_leaves_file_alone() {
        let dir = scratch_dir();
        let path = dir.join("config.toml");
        let broken = "this is [not toml";
        std::fs::write(&path, broken).unwrap();
        let (mut cfg, _) = AppConfig::load_or_read_only_default(&path);
        cfg.theme = "light".to_string();
        assert!(cfg.save_to(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        assert!(!sibling_path(&path, ".bak").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_keeps_backup_of_previous_file_and_no_temp_left() {
        let dir = scratch_dir();
        let path = dir.join("config.toml");
        let mut cfg = sample();
        cfg.save_to(&path).unwrap();
        let first = std::fs::read_to_string(&path).unwrap();

        cfg.theme = "light".to_string();
        cfg.save_to(&path).unwrap();

        let bak = std::fs::read_to_string(sibling_path(&path, ".bak")).unwrap();
        assert_eq!(bak, first);
        assert_eq!(AppConfig::load_from(&path).unwrap().theme, "light");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shortcut_overrides_round_trip_and_default_off() {
        let dir = scratch_dir();
        let path = dir.join("config.toml");
        let mut cfg = sample();
        assert!(cfg.single_key_shortcuts);
        let raw = toml::to_string_pretty(&cfg).unwrap();
        assert!(!raw.contains("[shortcuts]"), "{raw}");

        cfg.single_key_shortcuts = false;
        cfg.shortcuts
            .insert("archive".to_string(), vec!["y".to_string(), "ctrl-e".to_string()]);
        cfg.shortcuts.insert("delete".to_string(), Vec::new());
        cfg.save_to(&path).unwrap();
        let loaded = AppConfig::load_from(&path).unwrap();
        assert_eq!(loaded, cfg);

        // No accounts: `accounts = []` is a plain value that must not follow a table.
        let mut bare = AppConfig::default();
        bare.shortcuts.insert("sync".to_string(), vec!["ctrl-r".to_string()]);
        bare.save_to(&path).unwrap();
        assert_eq!(AppConfig::load_from(&path).unwrap(), bare);

        // Older files without the keys load with shortcuts on and no overrides.
        let old: AppConfig = toml::from_str("theme = \"light\"\n").unwrap();
        assert!(old.single_key_shortcuts);
        assert!(old.shortcuts.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn motion_follows_the_system_unless_set() {
        let old: AppConfig = toml::from_str("theme = \"light\"\n").unwrap();
        assert_eq!(old.motion, "system");
        assert_eq!(AppConfig::default().motion, "system");
        let reduced: AppConfig = toml::from_str("motion = \"reduced\"\n").unwrap();
        assert_eq!(reduced.motion, "reduced");
    }

    #[test]
    fn notification_text_defaults_to_everything_and_round_trips() {
        let old: AppConfig = toml::from_str("notify_new_mail = true\n").unwrap();
        assert_eq!(old.notification_text, "full");
        assert_eq!(AppConfig::default().notification_text, "full");
        let dir = std::env::temp_dir().join(format!("filamentmail-notif-text-{}", std::process::id()));
        let path = dir.join("config.toml");
        let cfg = AppConfig {
            notification_text: "hidden".to_string(),
            ..AppConfig::default()
        };
        cfg.save_to(&path).unwrap();
        assert_eq!(AppConfig::load_from(&path).unwrap().notification_text, "hidden");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn display_name_defaults_and_formats() {
        let raw = r#"
            id = "a"
            label = "example.com"
            email = "me@example.com"
            provider = "purelymail"
            imap_host = "imap.example.com"
            imap_port = 993
            smtp_host = "smtp.example.com"
            smtp_port = 465
            auth = { method = "password", username = "me@example.com" }
        "#;
        let mut acc: AccountConfig = toml::from_str(raw).unwrap();
        assert_eq!(acc.provider, ProviderKind::Imap);
        let saved = toml::to_string(&acc).unwrap();
        assert!(saved.contains("provider = \"imap\""), "{saved}");
        assert!(!saved.contains("purelymail"), "{saved}");
        assert_eq!(acc.display_name, None);
        assert_eq!(acc.from_display(), "me@example.com");
        acc.display_name = Some("   ".to_string());
        assert_eq!(acc.from_display(), "me@example.com");
        acc.display_name = Some(" Ada Lovelace ".to_string());
        assert_eq!(acc.from_display(), "Ada Lovelace <me@example.com>");
        assert!(!acc.server_saves_sent_copy());
        acc.provider = ProviderKind::Gmail;
        assert!(acc.server_saves_sent_copy());
    }

    #[test]
    fn identities_round_trip_and_older_files_have_none() {
        let dir = scratch_dir();
        let path = dir.join("config.toml");
        // A file written before identities existed: no aliases, nothing else lost.
        std::fs::write(
            &path,
            r#"theme = "dark"

[[accounts]]
id = "a"
label = "Work"
email = "me@example.com"
provider = "imap"
imap_host = "imap.example.com"
imap_port = 993
smtp_host = "smtp.example.com"
smtp_port = 465
display_name = "Ada Lovelace"
signature = "Ada"

[accounts.auth]
method = "password"
username = "me@example.com"
"#,
        )
        .unwrap();
        let old = AppConfig::load_from(&path).unwrap();
        assert!(old.accounts[0].identities.is_empty());
        assert_eq!(old.accounts[0].signature.as_deref(), Some("Ada"));
        // Saving it again writes no identities key.
        old.save_to(&path).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("identities"));

        let mut cfg = sample();
        cfg.accounts.push(AccountConfig::gmail_preset("g", "jo@gmail.com", ""));
        cfg.accounts[0].identities = vec![
            Identity::new("me+lists@example.com"),
            Identity {
                email: "support@example.com".to_string(),
                name: Some("Example Support".to_string()),
                signature: Some("The support team\nexample.com".to_string()),
                reply_to: Some("tickets@example.com".to_string()),
            },
        ];
        cfg.save_to(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("support@example.com"), "{raw}");
        let loaded = AppConfig::load_from(&path).unwrap();
        assert_eq!(loaded, cfg);
        assert!(loaded.accounts[1].identities.is_empty());
        // The account's own address stays its main one.
        assert_eq!(loaded.accounts[0].email, "me@example.com");
        assert_eq!(loaded.accounts[0].display_name.as_deref(), Some("Ada Lovelace"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gmail_and_outlook_presets_are_public_oauth() {
        let gmail = AccountConfig::gmail_preset("g", "a@gmail.com", "google-client");
        let outlook = AccountConfig::outlook_preset("o", "a@outlook.com", "ms-client");
        assert!(gmail.provider.oauth_only());
        assert!(outlook.provider.oauth_only());
        assert!(!AccountConfig::imap_preset("p", "a@example.com").provider.oauth_only());
        let raw = toml::to_string(&gmail).unwrap();
        assert!(raw.contains("o_auth2_pkce"), "{raw}");
        assert!(raw.contains("google-client"), "{raw}");
        assert!(!raw.contains("client_secret"), "{raw}");
        let back: AccountConfig = toml::from_str(&raw).unwrap();
        assert_eq!(back.auth, gmail.auth);
    }
}
