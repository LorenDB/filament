use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Purelymail,
    Gmail,
    Outlook,
}

impl ProviderKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Purelymail => "Purelymail",
            Self::Gmail => "Gmail",
            Self::Outlook => "Outlook",
        }
    }

    pub fn short_tag(self) -> &'static str {
        match self {
            Self::Purelymail => "purelymail",
            Self::Gmail => "gmail",
            Self::Outlook => "outlook",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountStatus {
    Connected,
    Syncing,
    NeedsAuth(String),
    Error(String),
}

impl AccountStatus {
    pub fn label(&self) -> &str {
        match self {
            Self::Connected => "connected",
            Self::Syncing => "syncing",
            Self::NeedsAuth(_) => "needs auth",
            Self::Error(_) => "error",
        }
    }

    pub fn needs_attention(&self) -> bool {
        matches!(self, Self::NeedsAuth(_) | Self::Error(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub label: String,
    pub email: String,
    pub provider: ProviderKind,
    pub status: AccountStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FolderRole {
    Inbox,
    Flagged,
    Sent,
    Drafts,
    Archive,
    Trash,
}

impl FolderRole {
    pub const SIDEBAR_ROLES: [Self; 6] = [
        Self::Inbox,
        Self::Flagged,
        Self::Sent,
        Self::Drafts,
        Self::Archive,
        Self::Trash,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Inbox => "Inbox",
            Self::Flagged => "Flagged",
            Self::Sent => "Sent",
            Self::Drafts => "Drafts",
            Self::Archive => "Archive",
            Self::Trash => "Trash",
        }
    }

    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Flagged => "flagged",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Archive => "archive",
            Self::Trash => "trash",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "flagged" => Self::Flagged,
            "sent" => Self::Sent,
            "drafts" => Self::Drafts,
            "archive" => Self::Archive,
            "trash" => Self::Trash,
            _ => Self::Inbox,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub role: FolderRole,
    pub account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    pub fn new(name: impl Into<String>, email: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            name: if name.trim().is_empty() {
                None
            } else {
                Some(name)
            },
            email: email.into(),
        }
    }

    pub fn from_email(email: impl Into<String>) -> Self {
        Self {
            name: None,
            email: email.into(),
        }
    }

    pub fn display_short(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.email)
    }

    pub fn display_full(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} <{}>", self.email),
            None => self.email.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

impl Attachment {
    pub fn human_size(&self) -> String {
        const KB: u64 = 1024;
        const MB: u64 = 1024 * 1024;
        if self.size_bytes >= MB {
            format!("{:.1} MB", self.size_bytes as f64 / MB as f64)
        } else if self.size_bytes >= KB {
            format!("{} KB", (self.size_bytes + KB - 1) / KB)
        } else {
            format!("{} B", self.size_bytes)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyBlock {
    Heading(String),
    Paragraph(String),
    Quote(String),
    Code(String),
    BulletList(Vec<String>),
    Divider,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub timestamp: String,
    pub body_blocks: Vec<BodyBlock>,
    pub raw_html: Option<String>,
    pub has_remote_images: bool,
    pub attachments: Vec<Attachment>,
    pub imap_uid: Option<u32>,
    pub imap_mailbox: Option<String>,
    pub message_id: Option<String>,
    pub sort_epoch: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxInfo {
    pub account_id: String,
    pub name: String,
    pub delimiter: Option<String>,
    pub role: Option<FolderRole>,
    pub unread_count: usize,
}

impl MailboxInfo {
    pub fn leaf_name(&self) -> &str {
        match &self.delimiter {
            Some(delim) if !delim.is_empty() => {
                self.name.rsplit(delim.as_str()).next().unwrap_or(&self.name)
            }
            _ => self.name.rsplit('/').next().unwrap_or(&self.name),
        }
    }

    pub fn depth(&self) -> usize {
        match &self.delimiter {
            Some(delim) if !delim.is_empty() => self.name.matches(delim.as_str()).count(),
            _ => self.name.matches('/').count(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderSelection {
    Role(FolderRole),
    Custom {
        account_id: String,
        mailbox_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub account_id: String,
    pub folder: FolderRole,
    pub imap_mailbox: Option<String>,
    pub subject: String,
    pub snippet: String,
    pub last_timestamp: String,
    pub unread: bool,
    pub flagged: bool,
    pub messages: Vec<Message>,
}

impl Thread {
    pub fn latest_sender_short(&self) -> &str {
        self.messages
            .last()
            .map(|m| m.from.display_short())
            .unwrap_or("Unknown")
    }

    pub fn has_html(&self) -> bool {
        self.messages.iter().any(|m| m.raw_html.is_some())
    }

    pub fn has_remote_images(&self) -> bool {
        self.messages.iter().any(|m| m.has_remote_images)
    }

    pub fn combined_raw_html(&self) -> Option<String> {
        let html_parts: Vec<&str> = self
            .messages
            .iter()
            .filter_map(|m| m.raw_html.as_deref())
            .collect();
        if html_parts.is_empty() {
            None
        } else {
            Some(html_parts.join("\n<hr/>\n"))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMode {
    All,
    Unread,
    Flagged,
}

impl FilterMode {
    pub const ALL: [Self; 3] = [Self::All, Self::Unread, Self::Flagged];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Unread => "Unread",
            Self::Flagged => "Flagged",
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct MailStore {
    pub accounts: Vec<Account>,
    pub mailboxes: Vec<MailboxInfo>,
    pub threads: Vec<Thread>,
    next_id: u64,
}

impl MailStore {
    pub fn new(accounts: Vec<Account>, threads: Vec<Thread>) -> Self {
        let next_id = (threads.len() as u64) + 100;
        Self {
            accounts,
            mailboxes: Vec::new(),
            threads,
            next_id,
        }
    }

    pub fn account_by_id(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn replace_data(&mut self, accounts: Vec<Account>, threads: Vec<Thread>) {
        self.accounts = accounts;
        self.threads = threads;
    }

    pub fn filtered_threads(
        &self,
        account_filter: Option<&str>,
        folder: FolderRole,
        filter_mode: FilterMode,
        query: &str,
    ) -> Vec<usize> {
        self.filtered_threads_with_fts(account_filter, folder, filter_mode, query, None)
    }

    pub fn filtered_threads_for_selection(
        &self,
        account_filter: Option<&str>,
        selection: &FolderSelection,
        filter_mode: FilterMode,
        query: &str,
        fts_thread_ids: Option<&HashSet<String>>,
    ) -> Vec<usize> {
        match selection {
            FolderSelection::Role(role) => {
                self.filtered_threads_with_fts(account_filter, *role, filter_mode, query, fts_thread_ids)
            }
            FolderSelection::Custom {
                account_id,
                mailbox_name,
            } => {
                let q = query.trim().to_lowercase();
                self.threads
                    .iter()
                    .enumerate()
                    .filter(|(_, thread)| {
                        if thread.account_id != *account_id {
                            return false;
                        }
                        if thread.imap_mailbox.as_deref() != Some(mailbox_name.as_str()) {
                            return false;
                        }
                        let matches_filter = match filter_mode {
                            FilterMode::All => true,
                            FilterMode::Unread => thread.unread,
                            FilterMode::Flagged => thread.flagged,
                        };
                        if !matches_filter {
                            return false;
                        }
                        if q.is_empty() {
                            return true;
                        }
                        if let Some(fts_ids) = fts_thread_ids {
                            return fts_ids.contains(&thread.id);
                        }
                        thread.subject.to_lowercase().contains(&q)
                            || thread.snippet.to_lowercase().contains(&q)
                    })
                    .map(|(idx, _)| idx)
                    .collect()
            }
        }
    }

    pub fn custom_folder_unread_count(&self, account_id: &str, mailbox_name: &str) -> usize {
        self.threads
            .iter()
            .filter(|t| {
                t.account_id == account_id
                    && t.imap_mailbox.as_deref() == Some(mailbox_name)
                    && t.unread
            })
            .count()
    }

    pub fn filtered_threads_with_fts(
        &self,
        account_filter: Option<&str>,
        folder: FolderRole,
        filter_mode: FilterMode,
        query: &str,
        fts_thread_ids: Option<&HashSet<String>>,
    ) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        self.threads
            .iter()
            .enumerate()
            .filter(|(_, thread)| {
                if let Some(acc) = account_filter
                    && thread.account_id != acc
                {
                    return false;
                }

                let in_folder = match folder {
                    FolderRole::Flagged => thread.flagged && thread.folder != FolderRole::Trash,
                    other => thread.folder == other,
                };
                if !in_folder {
                    return false;
                }

                let matches_filter = match filter_mode {
                    FilterMode::All => true,
                    FilterMode::Unread => thread.unread,
                    FilterMode::Flagged => thread.flagged,
                };
                if !matches_filter {
                    return false;
                }

                if q.is_empty() {
                    return true;
                }

                if let Some(fts_ids) = fts_thread_ids {
                    return fts_ids.contains(&thread.id);
                }

                let in_subject = thread.subject.to_lowercase().contains(&q);
                let in_snippet = thread.snippet.to_lowercase().contains(&q);
                let in_messages = thread.messages.iter().any(|m| {
                    m.from.display_full().to_lowercase().contains(&q)
                        || m.body_blocks.iter().any(|block| match block {
                            BodyBlock::Heading(s)
                            | BodyBlock::Paragraph(s)
                            | BodyBlock::Quote(s)
                            | BodyBlock::Code(s) => s.to_lowercase().contains(&q),
                            BodyBlock::BulletList(items) => {
                                items.iter().any(|item| item.to_lowercase().contains(&q))
                            }
                            BodyBlock::Divider => false,
                        })
                });

                in_subject || in_snippet || in_messages
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    pub fn unread_count(&self, account_filter: Option<&str>, folder: FolderRole) -> usize {
        self.threads
            .iter()
            .filter(|thread| {
                if let Some(acc) = account_filter
                    && thread.account_id != acc
                {
                    return false;
                }
                let in_folder = match folder {
                    FolderRole::Flagged => thread.flagged && thread.folder != FolderRole::Trash,
                    other => thread.folder == other,
                };
                in_folder && thread.unread
            })
            .count()
    }

    pub fn account_unread_count(&self, account_id: &str) -> usize {
        self.threads
            .iter()
            .filter(|t| t.account_id == account_id && t.folder == FolderRole::Inbox && t.unread)
            .count()
    }

    pub fn mark_read(&mut self, thread_id: &str) {
        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            thread.unread = false;
        }
    }

    pub fn toggle_unread(&mut self, thread_id: &str) -> Option<bool> {
        let thread = self.threads.iter_mut().find(|t| t.id == thread_id)?;
        thread.unread = !thread.unread;
        Some(thread.unread)
    }

    pub fn toggle_flagged(&mut self, thread_id: &str) -> Option<bool> {
        let thread = self.threads.iter_mut().find(|t| t.id == thread_id)?;
        thread.flagged = !thread.flagged;
        Some(thread.flagged)
    }

    pub fn archive_thread(&mut self, thread_id: &str) -> bool {
        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            thread.folder = FolderRole::Archive;
            thread.unread = false;
            true
        } else {
            false
        }
    }

    pub fn delete_thread(&mut self, thread_id: &str) -> bool {
        if let Some(pos) = self.threads.iter().position(|t| t.id == thread_id) {
            if self.threads[pos].folder == FolderRole::Trash {
                self.threads.remove(pos);
            } else {
                self.threads[pos].folder = FolderRole::Trash;
                self.threads[pos].unread = false;
            }
            true
        } else {
            false
        }
    }

    pub fn append_reply(&mut self, thread_id: &str, body_text: &str) -> Option<String> {
        let trimmed = body_text.trim();
        if trimmed.is_empty() {
            return None;
        }

        let thread_idx = self.threads.iter().position(|t| t.id == thread_id)?;
        let account_id = self.threads[thread_idx].account_id.clone();
        let sender = self
            .account_by_id(&account_id)
            .map(|a| Address::new(a.label.clone(), a.email.clone()))
            .unwrap_or_else(|| Address::from_email("me@local"));
        let recipients: Vec<Address> = self.threads[thread_idx]
            .messages
            .last()
            .map(|m| vec![m.from.clone()])
            .unwrap_or_default();

        self.next_id += 1;
        let msg_id = format!("msg-{}", self.next_id);
        let snippet = trimmed.lines().next().unwrap_or(trimmed).to_string();

        let thread = &mut self.threads[thread_idx];
        thread.unread = false;
        thread.last_timestamp = "now".to_string();
        thread.snippet = snippet;
        thread.messages.push(Message {
            id: msg_id.clone(),
            from: sender,
            to: recipients,
            cc: Vec::new(),
            timestamp: "just now".to_string(),
            body_blocks: trimmed
                .split("\n\n")
                .map(|p| BodyBlock::Paragraph(p.trim().to_string()))
                .collect(),
            raw_html: None,
            has_remote_images: false,
            attachments: Vec::new(),
            imap_uid: None,
            imap_mailbox: None,
            message_id: None,
            sort_epoch: 0,
        });

        Some(msg_id)
    }

    pub fn create_sent_thread(
        &mut self,
        account_id: &str,
        to_raw: &str,
        subject: &str,
        body_text: &str,
    ) -> Option<String> {
        let to_raw = to_raw.trim();
        let body_trimmed = body_text.trim();
        if to_raw.is_empty() || body_trimmed.is_empty() {
            return None;
        }

        let sender = self
            .account_by_id(account_id)
            .map(|a| Address::new(a.label.clone(), a.email.clone()))
            .unwrap_or_else(|| Address::from_email("me@local"));

        let recipients: Vec<Address> = to_raw
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(Address::from_email)
            .collect();

        self.next_id += 1;
        let thread_id = format!("thr-{}", self.next_id);
        let msg_id = format!("msg-{}", self.next_id);
        let subj = if subject.trim().is_empty() {
            "(no subject)".to_string()
        } else {
            subject.trim().to_string()
        };
        let snippet = body_trimmed
            .lines()
            .next()
            .unwrap_or(body_trimmed)
            .to_string();

        self.threads.insert(
            0,
            Thread {
                id: thread_id.clone(),
                account_id: account_id.to_string(),
                folder: FolderRole::Sent,
                imap_mailbox: None,
                subject: subj,
                snippet,
                last_timestamp: "now".to_string(),
                unread: false,
                flagged: false,
                messages: vec![Message {
                    id: msg_id,
                    from: sender,
                    to: recipients,
                    cc: Vec::new(),
                    timestamp: "just now".to_string(),
                    body_blocks: body_trimmed
                        .split("\n\n")
                        .map(|p| BodyBlock::Paragraph(p.trim().to_string()))
                        .collect(),
                    raw_html: None,
                    has_remote_images: false,
                    attachments: Vec::new(),
                    imap_uid: None,
                    imap_mailbox: None,
                    message_id: None,
                    sort_epoch: 0,
                }],
            },
        );

        Some(thread_id)
    }
}
