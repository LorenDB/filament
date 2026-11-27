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
    pub in_reply_to: Option<String>,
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
/// (Purelymail IMAP/SMTP, Gmail XOAUTH2, Outlook XOAUTH2 / Graph).
pub trait MailProvider: Send + Sync {
    fn account_id(&self) -> &str;
    fn sync_folder(&self, folder: FolderRole) -> anyhow::Result<Vec<Thread>>;
    fn send_message(&self, draft: &SendDraft) -> anyhow::Result<String>;
    fn set_flags(&self, thread_id: &str, unread: bool, flagged: bool) -> anyhow::Result<()>;
    fn move_thread(&self, thread_id: &str, target: FolderRole) -> anyhow::Result<()>;
}
