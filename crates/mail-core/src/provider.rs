use crate::model::{FolderRole, Thread};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendDraft {
    pub account_id: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    pub body_html: Option<String>,
    pub attachments: Vec<PathBuf>,
    /// Message-ID of the message being replied to (with or without `<>`).
    pub in_reply_to: Option<String>,
    /// The thread's Message-ID chain, oldest first, for the References
    /// header. The In-Reply-To parent is appended if missing.
    pub references: Vec<String>,
    /// The alias the message goes out as (From, and Reply-To when it has one),
    /// from `AccountConfig::alias_identity`. `None` sends as the account itself.
    pub identity: Option<crate::identity::Identity>,
    /// A calendar part sent beside the text, as `(METHOD, iCalendar text)`: the
    /// iTIP answer to an invitation (RFC 6047). `None` for other mail.
    pub calendar: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEvent {
    StatusChanged {
        account_id: String,
        message: String,
    },
    ThreadsUpdated {
        account_id: String,
        folder: FolderRole,
        count: usize,
    },
    AuthRequired {
        account_id: String,
        reason: String,
    },
    Error {
        account_id: String,
        detail: String,
    },
}

/// Clean boundary between the UI/store and live protocol backends
/// (generic IMAP/SMTP, Gmail XOAUTH2, Outlook XOAUTH2).
pub trait MailProvider: Send + Sync {
    fn account_id(&self) -> &str;
    fn sync_folder(&self, folder: FolderRole) -> anyhow::Result<Vec<Thread>>;
    fn send_message(&self, draft: &SendDraft) -> anyhow::Result<String>;
    fn set_flags(&self, thread_id: &str, unread: bool, flagged: bool) -> anyhow::Result<()>;
    fn move_thread(&self, thread_id: &str, target: FolderRole) -> anyhow::Result<()>;
}
