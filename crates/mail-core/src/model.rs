use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Any password IMAP/SMTP server. `provider = "purelymail"` in an older
    /// config.toml is this same variant.
    #[serde(alias = "purelymail")]
    Imap,
    Gmail,
    Outlook,
}

impl ProviderKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Imap => "IMAP",
            Self::Gmail => "Gmail",
            Self::Outlook => "Outlook",
        }
    }

    pub fn short_tag(self) -> &'static str {
        match self {
            Self::Imap => "imap",
            Self::Gmail => "gmail",
            Self::Outlook => "outlook",
        }
    }

    /// Gmail and Outlook accept an OAuth 2.0 browser sign-in and no password.
    pub fn oauth_only(self) -> bool {
        matches!(self, Self::Gmail | Self::Outlook)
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
    /// The other addresses the account sends from (its settings' aliases).
    pub identities: Vec<crate::identity::Identity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum FolderRole {
    #[default]
    Inbox,
    /// Virtual view of the `\Flagged` message flag. Gmail's Starred mailbox
    /// is this same role, not a second folder.
    Flagged,
    /// Virtual view of the conversations snoozed on this computer
    /// (`crate::snooze`). On the server they stay in the Inbox.
    Snoozed,
    /// Gmail's Important label and the `\Important` special-use mailbox.
    Important,
    Sent,
    Drafts,
    /// Mail waiting to be sent (Outlook's Outbox).
    Outbox,
    Archive,
    /// Spam and Junk, whatever the provider calls the mailbox.
    Junk,
    Trash,
    /// Outlook's Notes mailbox.
    Notes,
    /// A mailbox with no special role (a user folder or a provider label). Its
    /// messages are shown under that folder only, never in Archive.
    Custom,
}

impl FolderRole {
    pub const SIDEBAR_ROLES: [Self; 11] = [
        Self::Inbox,
        Self::Flagged,
        Self::Snoozed,
        Self::Important,
        Self::Sent,
        Self::Drafts,
        Self::Outbox,
        Self::Archive,
        Self::Junk,
        Self::Trash,
        Self::Notes,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Inbox => "Inbox",
            Self::Flagged => "Flagged",
            Self::Snoozed => "Snoozed",
            Self::Important => "Important",
            Self::Sent => "Sent",
            Self::Drafts => "Drafts",
            Self::Outbox => "Outbox",
            Self::Archive => "Archive",
            Self::Junk => "Junk",
            Self::Trash => "Trash",
            Self::Notes => "Notes",
            Self::Custom => "Folder",
        }
    }

    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Flagged => "flagged",
            Self::Snoozed => "snoozed",
            Self::Important => "important",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Outbox => "outbox",
            Self::Archive => "archive",
            Self::Junk => "junk",
            Self::Trash => "trash",
            Self::Notes => "notes",
            Self::Custom => "custom",
        }
    }

    /// Whether this is a "real" location for a message, as opposed to an
    /// archive-like catch-all (`Archive`, which also covers Gmail's All Mail)
    /// or a cross-cutting view (`Flagged`, `Important`). A message with a copy
    /// in a primary folder is shown there and not in Archive. `Custom` is
    /// neither: a message only in a user folder shows in that folder and not
    /// in Archive.
    pub fn is_primary_location(self) -> bool {
        matches!(
            self,
            Self::Inbox | Self::Sent | Self::Drafts | Self::Outbox | Self::Junk | Self::Trash | Self::Notes
        )
    }

    /// These mailboxes are not part of the regular account sync. Open one
    /// and its messages are fetched then.
    pub fn loads_on_open(self) -> bool {
        matches!(self, Self::Important | Self::Outbox | Self::Junk | Self::Notes)
    }

    /// Rank used to pick the representative copy of a message stored in
    /// several mailboxes (lower wins).
    pub fn copy_preference(self) -> u8 {
        match self {
            Self::Inbox => 0,
            Self::Sent => 1,
            Self::Drafts => 2,
            Self::Outbox => 3,
            Self::Notes => 4,
            Self::Trash => 5,
            Self::Junk => 6,
            Self::Important => 7,
            Self::Flagged => 8,
            Self::Custom => 9,
            Self::Archive => 10,
            Self::Snoozed => 11,
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "flagged" => Self::Flagged,
            "snoozed" => Self::Snoozed,
            "important" => Self::Important,
            "sent" => Self::Sent,
            "drafts" => Self::Drafts,
            "outbox" => Self::Outbox,
            "archive" => Self::Archive,
            "junk" => Self::Junk,
            "trash" => Self::Trash,
            "notes" => Self::Notes,
            "custom" => Self::Custom,
            _ => Self::Inbox,
        }
    }

    /// A `Custom` row whose mailbox is a known special folder takes that role.
    /// Already-synced Gmail/Outlook mail then shows in the sidebar folder
    /// without a second download.
    pub fn resolved(self, mailbox: Option<&str>) -> Self {
        if self != Self::Custom {
            return self;
        }
        mailbox
            .and_then(|name| Self::classify(name, None, &[]))
            .unwrap_or(self)
    }

    /// How strongly the LIST attributes `attrs` say this role (RFC 6154):
    /// `Some(0)` for the role's own flag, `Some(1)` for a weaker equivalent
    /// (`\All` for Archive), `None` without one. Lower ranks win.
    pub fn special_use_rank(self, attrs: &[String]) -> Option<u8> {
        let attr = |needle: &str| has_special_use(attrs, needle);
        match self {
            Self::Sent => attr("Sent").then_some(0),
            Self::Drafts => attr("Drafts").then_some(0),
            Self::Trash => attr("Trash").then_some(0),
            Self::Junk => attr("Junk").then_some(0),
            Self::Archive if attr("Archive") => Some(0),
            Self::Archive => attr("All").then_some(1),
            Self::Flagged => attr("Flagged").then_some(0),
            Self::Important => attr("Important").then_some(0),
            Self::Inbox | Self::Snoozed | Self::Outbox | Self::Notes | Self::Custom => None,
        }
    }

    /// Exchange's sync-failure tree. These are not mail and stay out of the
    /// folder list.
    pub fn is_hidden_mailbox(name: &str, delimiter: Option<&str>) -> bool {
        let parts = mailbox_parts(name, delimiter);
        let sync_issues = parts.iter().any(|part| part.eq_ignore_ascii_case("sync issues"));
        sync_issues
            || parts.iter().any(|part| {
                part.eq_ignore_ascii_case("local failures")
                    || part.eq_ignore_ascii_case("server failures")
            })
    }

    /// Maps a server mailbox onto a shared role. `attrs` are the IMAP LIST
    /// attributes as their debug text (`Junk`, or `Extension("\\Important")`
    /// for attributes the IMAP crate does not name). Names cover Gmail and
    /// Outlook without a special-use flag. `None` is a user folder.
    pub fn classify(name: &str, delimiter: Option<&str>, attrs: &[String]) -> Option<Self> {
        if Self::is_hidden_mailbox(name, delimiter) {
            return None;
        }
        let leaf = mailbox_leaf(name, delimiter);
        let leaf_is = |names: &[&str]| names.iter().any(|n| leaf.eq_ignore_ascii_case(n));
        let attr = |needle: &str| has_special_use(attrs, needle);

        if name.eq_ignore_ascii_case("INBOX")
            || (leaf.eq_ignore_ascii_case("inbox") && mailbox_parts(name, delimiter).len() == 1)
        {
            return Some(Self::Inbox);
        }
        if attr("Sent") || leaf_is(&["sent", "sent mail", "sent messages", "sent items"]) {
            return Some(Self::Sent);
        }
        if attr("Drafts") || leaf_is(&["drafts", "draft"]) {
            return Some(Self::Drafts);
        }
        if attr("Trash") || leaf_is(&["trash", "deleted", "deleted items", "deleted messages", "bin"]) {
            return Some(Self::Trash);
        }
        if attr("Junk") || leaf_is(&["junk", "spam", "junk email", "junk e-mail", "bulk mail"]) {
            return Some(Self::Junk);
        }
        if attr("Archive") || attr("All") || leaf_is(&["archive", "all mail"]) {
            return Some(Self::Archive);
        }
        if attr("Flagged") || leaf_is(&["starred", "flagged"]) {
            return Some(Self::Flagged);
        }
        if attr("Important") || leaf_is(&["important"]) {
            return Some(Self::Important);
        }
        if leaf_is(&["outbox", "outgoing", "unsent messages"]) {
            return Some(Self::Outbox);
        }
        if leaf_is(&["notes"]) {
            return Some(Self::Notes);
        }
        None
    }
}

fn mailbox_parts<'a>(name: &'a str, delimiter: Option<&str>) -> Vec<&'a str> {
    let delim = delimiter.filter(|d| !d.is_empty()).unwrap_or("/");
    let parts: Vec<&str> = name.split(delim).filter(|part| !part.is_empty()).collect();
    if parts.is_empty() { vec![name] } else { parts }
}

fn mailbox_leaf<'a>(name: &'a str, delimiter: Option<&str>) -> &'a str {
    mailbox_parts(name, delimiter).last().copied().unwrap_or(name)
}

fn has_special_use(attrs: &[String], name: &str) -> bool {
    let needle = name.to_ascii_lowercase();
    let marked = format!("\\{needle}");
    attrs.iter().any(|attr| {
        let lower = attr.to_ascii_lowercase();
        lower == needle || lower.contains(&marked)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub role: FolderRole,
    pub account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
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

    fn is_any_of(&self, emails: &[String]) -> bool {
        emails.iter().any(|e| e.trim().eq_ignore_ascii_case(self.email.trim()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Attachment {
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    /// Content-ID without angle brackets, used by `cid:` references in HTML.
    #[serde(default)]
    pub content_id: Option<String>,
    /// Whether the part is meant to be rendered inside the message body.
    #[serde(default)]
    pub inline: bool,
}

pub fn human_size_bytes(size_bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if size_bytes >= MB {
        format!("{:.1} MB", size_bytes as f64 / MB as f64)
    } else if size_bytes >= KB {
        format!("{} KB", (size_bytes + KB - 1) / KB)
    } else {
        format!("{} B", size_bytes)
    }
}

impl Attachment {
    pub fn human_size(&self) -> String {
        human_size_bytes(self.size_bytes)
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

/// One stored copy of a message (a row in the local DB). The same message can
/// live in several mailboxes, e.g. INBOX and Gmail's All Mail.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessageCopy {
    pub row_id: String,
    pub folder: FolderRole,
    pub imap_mailbox: Option<String>,
    pub imap_uid: Option<u32>,
}

/// A logical message: copies sharing a Message-ID are deduplicated into one
/// `Message`, whose top-level location fields describe the preferred copy.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Message {
    pub id: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// Set on drafts and on messages we sent; empty for received mail.
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    pub timestamp: String,
    pub body_blocks: Vec<BodyBlock>,
    pub raw_html: Option<String>,
    pub has_remote_images: bool,
    pub attachments: Vec<Attachment>,
    pub imap_uid: Option<u32>,
    pub imap_mailbox: Option<String>,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub sort_epoch: i64,
    pub folder: FolderRole,
    pub unread: bool,
    pub flagged: bool,
    /// How the message says to leave its mailing list, when it does.
    pub unsubscribe: Option<crate::unsubscribe::ListUnsubscribe>,
    /// The addresses it was delivered to (`Delivered-To` and the like), in header
    /// order: which of the account's addresses mail that names none of them in
    /// To or Cc (a Bcc, a list, a forward) reached.
    pub delivered_to: Vec<String>,
    /// Every stored copy, including the preferred one. Empty means the message
    /// only exists where its top-level `folder`/`imap_mailbox` say.
    pub copies: Vec<MessageCopy>,
}

/// Longest reply quote, so a huge message doesn't freeze the composer.
const MAX_QUOTE_CHARS: usize = 20_000;

impl Message {
    /// The message as plain text, quoted passages marked with `> `.
    pub fn plain_text(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        for block in &self.body_blocks {
            match block {
                BodyBlock::Heading(s) | BodyBlock::Paragraph(s) | BodyBlock::Code(s) => {
                    out.push(s.clone())
                }
                BodyBlock::Quote(s) => out.push(prefix_lines(s, "> ")),
                BodyBlock::BulletList(items) => {
                    out.push(items.iter().map(|i| format!("- {i}")).collect::<Vec<_>>().join("\n"))
                }
                BodyBlock::Divider => out.push("---".to_string()),
            }
        }
        out.join("\n\n")
    }

    /// Attribution line and quoted body, for the end of a reply.
    pub fn quoted_for_reply(&self, now: &jiff::Zoned) -> String {
        let when = format_full_date(self.sort_epoch, now);
        let who = self.from.display_full();
        let head = if when.is_empty() {
            format!("{who} wrote:")
        } else {
            format!("On {when}, {who} wrote:")
        };
        let mut body = self.plain_text();
        if body.chars().count() > MAX_QUOTE_CHARS {
            body = body.chars().take(MAX_QUOTE_CHARS).collect::<String>() + "\n[…]";
        }
        format!("{head}\n{}", prefix_lines(&body, "> "))
    }

    fn locations(&self) -> Vec<(FolderRole, Option<&str>)> {
        if self.copies.is_empty() {
            vec![(self.folder, self.imap_mailbox.as_deref())]
        } else {
            self.copies
                .iter()
                .map(|c| (c.folder, c.imap_mailbox.as_deref()))
                .collect()
        }
    }

    /// A message is trashed when any copy of it is in Trash.
    pub fn is_trashed(&self) -> bool {
        self.locations().iter().any(|(f, _)| *f == FolderRole::Trash)
    }

    /// Whether this message makes its thread show up in `role`.
    pub fn in_role(&self, role: FolderRole) -> bool {
        location_in_role(&self.locations(), role, self.flagged)
    }

    /// Whether a non-trashed copy of this message lives in `mailbox`.
    pub fn in_mailbox(&self, mailbox: &str) -> bool {
        let locs = self.locations();
        !locs.iter().any(|(f, _)| *f == FolderRole::Trash)
            && locs.iter().any(|(_, mb)| *mb == Some(mailbox))
    }

    pub fn is_from_any(&self, emails: &[String]) -> bool {
        self.from.is_any_of(emails)
    }

    /// Attachments to offer as chips alongside their original `part_index` in
    /// `self.attachments` (matching `attachment_parts.part_index` in the DB):
    /// inline parts the HTML body references via `cid:` are rendered in place,
    /// so they are hidden here.
    pub fn visible_attachments_indexed(&self) -> Vec<(usize, &Attachment)> {
        let html_lower = self.raw_html.as_deref().map(str::to_ascii_lowercase);
        self.attachments
            .iter()
            .enumerate()
            .filter(|(_, att)| {
                let (Some(html), Some(cid)) = (html_lower.as_deref(), att.content_id.as_deref())
                else {
                    return true;
                };
                let cid = cid.trim().trim_matches(|c| c == '<' || c == '>');
                cid.is_empty() || !html.contains(&format!("cid:{}", cid.to_ascii_lowercase()))
            })
            .collect()
    }

    /// Attachments to offer as chips: inline parts the HTML body references
    /// via `cid:` are rendered in place, so they are hidden here.
    pub fn visible_attachments(&self) -> Vec<&Attachment> {
        self.visible_attachments_indexed()
            .into_iter()
            .map(|(_, att)| att)
            .collect()
    }

    /// Moves the copies an archive/delete issued from `source` acts on to
    /// `target`. Returns whether any copy moved.
    fn move_copies(&mut self, source: &FolderSelection, target: FolderRole) -> bool {
        if self.copies.is_empty() {
            self.copies.push(MessageCopy {
                row_id: self.id.clone(),
                folder: self.folder,
                imap_mailbox: self.imap_mailbox.clone(),
                imap_uid: self.imap_uid,
            });
        }
        let selected = copies_to_move(&self.copies, source, target);
        for &idx in &selected {
            self.copies[idx].folder = target;
        }
        if let Some(best) = self.copies.iter().min_by_key(|c| c.folder.copy_preference()) {
            self.folder = best.folder;
        }
        !selected.is_empty()
    }
}

fn location_in_role(locs: &[(FolderRole, Option<&str>)], role: FolderRole, flagged: bool) -> bool {
    let trashed = locs.iter().any(|(f, _)| *f == FolderRole::Trash);
    match role {
        FolderRole::Trash => trashed,
        _ if trashed => false,
        FolderRole::Flagged => flagged,
        // In the archive mailbox (Gmail: All Mail) and nowhere primary. A copy
        // only in a user folder is not archived.
        FolderRole::Archive => {
            locs.iter().any(|(f, _)| *f == FolderRole::Archive)
                && !locs.iter().any(|(f, _)| f.is_primary_location())
        }
        other => locs.iter().any(|(f, _)| *f == other),
    }
}

/// Decides which copies of one logical message an archive or delete issued
/// while viewing `source` should act on (indices into `copies`). Only copies
/// in the viewed folder move, so archiving an Inbox thread leaves your
/// replies in Sent. Shared by the in-memory store and `MailDb`.
pub fn copies_to_move(
    copies: &[MessageCopy],
    source: &FolderSelection,
    target: FolderRole,
) -> Vec<usize> {
    let locs: Vec<(FolderRole, Option<&str>)> = copies
        .iter()
        .map(|c| (c.folder, c.imap_mailbox.as_deref()))
        .collect();
    let trashed = locs.iter().any(|(f, _)| *f == FolderRole::Trash);
    let pick = |pred: &dyn Fn(&MessageCopy) -> bool| -> Vec<usize> {
        copies
            .iter()
            .enumerate()
            .filter(|(_, c)| pred(c))
            .map(|(i, _)| i)
            .collect()
    };
    match source {
        FolderSelection::Role(FolderRole::Trash) => {
            if trashed {
                pick(&|c| c.folder == FolderRole::Trash)
            } else {
                Vec::new()
            }
        }
        _ if trashed => Vec::new(),
        FolderSelection::Role(FolderRole::Flagged) => {
            if target == FolderRole::Archive {
                pick(&|c| c.folder == FolderRole::Inbox)
            } else {
                pick(&|c| c.folder != target)
            }
        }
        FolderSelection::Role(FolderRole::Archive) => {
            if location_in_role(&locs, FolderRole::Archive, false) {
                pick(&|c| c.folder == FolderRole::Archive)
            } else {
                Vec::new()
            }
        }
        FolderSelection::Role(role) => pick(&|c| c.folder == *role),
        FolderSelection::Custom { mailbox_name, .. } => {
            pick(&|c| c.imap_mailbox.as_deref() == Some(mailbox_name.as_str()))
        }
    }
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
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

    /// Whether any message in this thread has at least one visible attachment.
    pub fn has_attachments(&self) -> bool {
        self.messages
            .iter()
            .any(|m| !m.visible_attachments_indexed().is_empty())
    }

    pub fn attachment_count(&self) -> usize {
        self.messages
            .iter()
            .map(|m| m.visible_attachments_indexed().len())
            .sum()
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

    /// A thread appears in `role` if any of its messages does (trashed
    /// messages only count for Trash).
    pub fn in_folder(&self, role: FolderRole) -> bool {
        self.messages.iter().any(|m| m.in_role(role))
    }

    /// Whether any non-trashed message has a copy in the custom `mailbox`.
    pub fn in_mailbox(&self, mailbox: &str) -> bool {
        self.messages.iter().any(|m| m.in_mailbox(mailbox))
    }

    /// Recomputes the thread-level unread/flagged/folder fields from the
    /// per-message state.
    pub fn refresh_state(&mut self) {
        self.unread = self.messages.iter().any(|m| m.unread);
        self.flagged = self.messages.iter().any(|m| m.flagged);
        let representative = self
            .messages
            .iter()
            .rev()
            .find(|m| !m.is_trashed())
            .map(|m| (m.folder, m.imap_mailbox.clone()))
            .or_else(|| {
                self.messages
                    .last()
                    .map(|m| (FolderRole::Trash, m.imap_mailbox.clone()))
            });
        if let Some((folder, mailbox)) = representative {
            self.folder = folder;
            self.imap_mailbox = mailbox;
        }
    }

    /// The message a reply answers: the latest one not sent by us, else the
    /// latest message.
    fn reply_parent(&self, self_emails: &[String]) -> Option<&Message> {
        self.messages
            .iter()
            .rev()
            .find(|m| !m.is_from_any(self_emails))
    }

    /// The text a reply quotes: "On <date>, <sender> wrote:" and the answered message
    /// with each line marked `> `. `None` when the conversation has no message.
    pub fn reply_quote(&self, self_emails: &[String]) -> Option<String> {
        let parent = self.reply_parent(self_emails).or_else(|| self.messages.last())?;
        Some(parent.quoted_for_reply(&jiff::Zoned::now()))
    }

    /// Who a plain reply goes to: the latest message not sent by us, via its
    /// Reply-To if present, else its From. If every message is ours, the
    /// first To of the latest message.
    pub fn reply_target(&self, self_emails: &[String]) -> Option<Address> {
        self.reply_parent(self_emails)
            .or_else(|| self.messages.last())?
            .reply_address(self_emails)
    }

    /// Extra recipients for reply-all (meant for Cc): the parent message's
    /// To + Cc, minus our own addresses and the `reply_target`, deduplicated
    /// case-insensitively.
    pub fn reply_all_recipients(&self, self_emails: &[String]) -> Vec<Address> {
        self.reply_parent(self_emails)
            .or_else(|| self.messages.last())
            .map(|parent| parent.reply_all_cc(self_emails))
            .unwrap_or_default()
    }

    /// Threading headers for a reply to the latest message that has a
    /// Message-ID: `(In-Reply-To, References)` (see `Message::reply_headers`).
    pub fn reply_headers(&self) -> (Option<String>, Vec<String>) {
        match self.messages.iter().rev().find(|m| m.message_id.is_some()) {
            Some(parent) => parent.reply_headers(),
            None => (None, Vec::new()),
        }
    }

    /// Whether a plain reply to the conversation answers `message_id`, which is
    /// what the reply box under the reader sends.
    pub fn replies_answer(&self, message_id: &str, self_emails: &[String]) -> bool {
        self.reply_parent(self_emails)
            .or_else(|| self.messages.last())
            .is_some_and(|m| m.id == message_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recency {
    Today,
    ThisWeek,
    ThisYear,
    Older,
}

fn local_time(epoch: i64, now: &jiff::Zoned) -> Option<(jiff::Zoned, Recency)> {
    let zoned = jiff::Timestamp::from_second(epoch)
        .ok()?
        .to_zoned(now.time_zone().clone());
    let date = zoned.date();
    let today = now.date();
    let week_start = today.checked_sub(jiff::Span::new().days(6)).unwrap_or(today);
    let recency = if date == today {
        Recency::Today
    } else if date < today && date >= week_start {
        Recency::ThisWeek
    } else if date.year() == today.year() {
        Recency::ThisYear
    } else {
        Recency::Older
    };
    Some((zoned, recency))
}

/// Compact timestamp for the thread list, in `now`'s time zone: "14:03"
/// today, "Mon 14:03" within the last week, "Nov 3" this year, else
/// "2024-11-03".
pub fn format_list_timestamp(epoch: i64, now: &jiff::Zoned) -> String {
    let Some((t, recency)) = local_time(epoch, now) else {
        return String::new();
    };
    match recency {
        Recency::Today => t.strftime("%H:%M").to_string(),
        Recency::ThisWeek => t.strftime("%a %H:%M").to_string(),
        Recency::ThisYear => format!("{} {}", t.strftime("%b"), t.day()),
        Recency::Older => t.strftime("%Y-%m-%d").to_string(),
    }
}

/// Like [`format_list_timestamp`], but always includes the time of day.
pub fn format_message_timestamp(epoch: i64, now: &jiff::Zoned) -> String {
    let Some((t, recency)) = local_time(epoch, now) else {
        return String::new();
    };
    match recency {
        Recency::Today => t.strftime("%H:%M").to_string(),
        Recency::ThisWeek => t.strftime("%a %H:%M").to_string(),
        Recency::ThisYear => format!("{} {} {}", t.strftime("%b"), t.day(), t.strftime("%H:%M")),
        Recency::Older => t.strftime("%Y-%m-%d %H:%M").to_string(),
    }
}

/// Puts `prefix` at the start of every line (`>` alone on blank lines).
fn prefix_lines(text: &str, prefix: &str) -> String {
    text.lines()
        .map(|l| {
            if l.trim().is_empty() {
                prefix.trim_end().to_string()
            } else {
                format!("{prefix}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// [`format_full_date`] in the current time zone.
pub fn full_date_now(epoch: i64) -> String {
    format_full_date(epoch, &jiff::Zoned::now())
}

/// The unabbreviated date and time, for a hover or a details view:
/// "Friday, November 27, 2026 at 14:03".
pub fn format_full_date(epoch: i64, now: &jiff::Zoned) -> String {
    let Some((t, _)) = local_time(epoch, now) else {
        return String::new();
    };
    format!(
        "{}, {} {}, {} at {}",
        t.strftime("%A"),
        t.strftime("%B"),
        t.day(),
        t.year(),
        t.strftime("%H:%M")
    )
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
    /// Snoozed conversations (thread id) and when they come back (Unix seconds):
    /// in the Snoozed view, not the Inbox.
    pub snoozed: HashMap<String, i64>,
    /// Conversations back from a snooze and when they came back, so they sort at
    /// the top of the Inbox by that time.
    pub woken: HashMap<String, i64>,
    next_id: u64,
}

impl MailStore {
    pub fn new(accounts: Vec<Account>, threads: Vec<Thread>) -> Self {
        // Mail written here is `thr-N` / `msg-N`: numbered on from the largest such
        // id already there, so it never takes a sample message's.
        let numbered = |id: &str| -> Option<u64> {
            id.strip_prefix("thr-")
                .or_else(|| id.strip_prefix("msg-"))?
                .parse()
                .ok()
        };
        let next_id = threads
            .iter()
            .flat_map(|t| {
                std::iter::once(t.id.as_str()).chain(t.messages.iter().map(|m| m.id.as_str()))
            })
            .filter_map(numbered)
            .max()
            .unwrap_or(0);
        Self {
            accounts,
            mailboxes: Vec::new(),
            threads,
            snoozed: HashMap::new(),
            woken: HashMap::new(),
            next_id,
        }
    }

    /// Whether `thread` shows in the `role` view: as in [`Thread::in_folder`], except
    /// that a snoozed conversation shows in Snoozed instead of the Inbox.
    pub fn shows_in(&self, thread: &Thread, role: FolderRole) -> bool {
        match role {
            FolderRole::Inbox => {
                !self.snoozed.contains_key(&thread.id) && thread.in_folder(FolderRole::Inbox)
            }
            FolderRole::Snoozed => {
                self.snoozed.contains_key(&thread.id) && thread.in_folder(FolderRole::Inbox)
            }
            other => thread.in_folder(other),
        }
    }

    /// Takes in the snoozed and woken conversations (`crate::snooze`), and sorts
    /// a woken one by the time it came back while that is newer than its mail.
    pub fn set_snoozes(&mut self, entries: &[crate::snooze::SnoozeEntry]) {
        self.snoozed.clear();
        self.woken.clear();
        for entry in entries {
            match entry.woke_at {
                None => self.snoozed.insert(entry.thread_id.clone(), entry.wake_at),
                Some(at) => self.woken.insert(entry.thread_id.clone(), at),
            };
        }
        self.sort_threads();
    }

    /// Newest first, a woken conversation counting from when it came back.
    pub fn sort_threads(&mut self) {
        let woken = &self.woken;
        if woken.is_empty() {
            return;
        }
        self.threads.sort_by_cached_key(|t| {
            let latest = t.messages.iter().map(|m| m.sort_epoch).max().unwrap_or(0);
            std::cmp::Reverse(woken.get(&t.id).map_or(latest, |&at| at.max(latest)))
        });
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
                        if !thread.in_mailbox(mailbox_name) {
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
            .filter(|t| t.account_id == account_id && t.unread && t.in_mailbox(mailbox_name))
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

                if !self.shows_in(thread, folder) {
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
                        || m.attachments
                            .iter()
                            .any(|a| a.filename.to_lowercase().contains(&q))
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
                thread.unread && self.shows_in(thread, folder)
            })
            .count()
    }

    pub fn account_unread_count(&self, account_id: &str) -> usize {
        self.threads
            .iter()
            .filter(|t| {
                t.account_id == account_id && t.unread && self.shows_in(t, FolderRole::Inbox)
            })
            .count()
    }

    /// Our own addresses for `account_id`, for reply helpers: the account's address
    /// and every alias it sends from.
    pub fn self_emails(&self, account_id: &str) -> Vec<String> {
        self.account_by_id(account_id)
            .map(|a| {
                std::iter::once(a.email.clone())
                    .chain(a.identities.iter().map(|i| i.email.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn thread_mut(&mut self, thread_id: &str) -> Option<&mut Thread> {
        self.threads.iter_mut().find(|t| t.id == thread_id)
    }

    pub fn mark_read(&mut self, thread_id: &str) {
        if let Some(thread) = self.thread_mut(thread_id) {
            for m in &mut thread.messages {
                m.unread = false;
            }
            thread.unread = false;
        }
    }

    pub fn toggle_unread(&mut self, thread_id: &str) -> Option<bool> {
        let thread = self.thread_mut(thread_id)?;
        let unread = !thread.unread;
        for m in &mut thread.messages {
            m.unread = unread;
        }
        thread.unread = unread;
        Some(unread)
    }

    /// Sets the read and flagged state of every message of a thread.
    pub fn set_thread_flags(&mut self, thread_id: &str, unread: bool, flagged: bool) -> bool {
        let Some(thread) = self.thread_mut(thread_id) else {
            return false;
        };
        for m in &mut thread.messages {
            m.unread = unread;
            m.flagged = flagged;
        }
        thread.unread = unread;
        thread.flagged = flagged;
        true
    }

    /// Marks every message of these threads read. Returns how many threads
    /// were unread.
    pub fn mark_threads_read(&mut self, thread_ids: &[String]) -> usize {
        let mut changed = 0;
        for id in thread_ids {
            if let Some(thread) = self.thread_mut(id) {
                changed += usize::from(thread.unread);
                for m in &mut thread.messages {
                    m.unread = false;
                }
                thread.unread = false;
            }
        }
        changed
    }

    pub fn toggle_flagged(&mut self, thread_id: &str) -> Option<bool> {
        let thread = self.thread_mut(thread_id)?;
        let flagged = !thread.flagged;
        for m in &mut thread.messages {
            m.flagged = flagged;
        }
        thread.flagged = flagged;
        Some(flagged)
    }

    /// Archives the messages of `thread_id` that are in `source` (the folder
    /// being viewed); messages elsewhere, e.g. your replies in Sent, stay put.
    pub fn archive_thread(&mut self, thread_id: &str, source: &FolderSelection) -> bool {
        let Some(thread) = self.thread_mut(thread_id) else {
            return false;
        };
        for m in &mut thread.messages {
            if m.move_copies(source, FolderRole::Archive) {
                m.unread = false;
            }
        }
        thread.refresh_state();
        true
    }

    /// Moves the messages of `thread_id` that are in `source` to Trash, or,
    /// when `source` is Trash, permanently drops the trashed messages (and the
    /// thread once nothing is left).
    pub fn delete_thread(&mut self, thread_id: &str, source: &FolderSelection) -> bool {
        let Some(pos) = self.threads.iter().position(|t| t.id == thread_id) else {
            return false;
        };
        let thread = &mut self.threads[pos];
        if *source == FolderSelection::Role(FolderRole::Trash) {
            let latest_before = thread.messages.last().map(|m| m.id.clone());
            thread.messages.retain(|m| !m.is_trashed());
            let Some(latest) = thread.messages.last() else {
                self.threads.remove(pos);
                return true;
            };
            if latest_before.as_deref() != Some(latest.id.as_str()) {
                if !latest.subject.is_empty() {
                    thread.subject = latest.subject.clone();
                }
                thread.snippet = latest.snippet.clone();
                thread.last_timestamp = latest.timestamp.clone();
            }
        } else {
            for m in &mut thread.messages {
                if m.move_copies(source, FolderRole::Trash) {
                    m.unread = false;
                }
            }
        }
        thread.refresh_state();
        true
    }

    pub fn append_reply(&mut self, thread_id: &str, body_text: &str) -> Option<String> {
        self.append_reply_with_attachments(thread_id, body_text, Vec::new())
    }

    pub fn append_reply_with_attachments(
        &mut self,
        thread_id: &str,
        body_text: &str,
        attachments: Vec<Attachment>,
    ) -> Option<String> {
        let trimmed = body_text.trim();
        if trimmed.is_empty() && attachments.is_empty() {
            return None;
        }

        let thread_idx = self.threads.iter().position(|t| t.id == thread_id)?;
        let account_id = self.threads[thread_idx].account_id.clone();
        let sender = self
            .account_by_id(&account_id)
            .map(|a| Address::new(a.label.clone(), a.email.clone()))
            .unwrap_or_else(|| Address::from_email("me@local"));
        let self_emails = self.self_emails(&account_id);
        let recipients: Vec<Address> = self.threads[thread_idx]
            .reply_target(&self_emails)
            .into_iter()
            .collect();

        self.next_id += 1;
        let msg_id = format!("msg-{}", self.next_id);
        let snippet = if trimmed.is_empty() {
            attachment_fallback_snippet(&attachments)
        } else {
            trimmed.lines().next().unwrap_or(trimmed).to_string()
        };
        let body_blocks = if trimmed.is_empty() {
            Vec::new()
        } else {
            trimmed
                .split("\n\n")
                .map(|p| BodyBlock::Paragraph(p.trim().to_string()))
                .collect()
        };

        let thread = &mut self.threads[thread_idx];
        thread.unread = false;
        thread.last_timestamp = "now".to_string();
        thread.snippet = snippet;
        let subject = thread.subject.clone();
        thread.messages.push(Message {
            id: msg_id.clone(),
            from: sender,
            to: recipients,
            subject,
            snippet: thread.snippet.clone(),
            timestamp: "just now".to_string(),
            body_blocks,
            attachments,
            folder: FolderRole::Sent,
            ..Default::default()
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
        self.create_sent_thread_with_attachments(account_id, to_raw, subject, body_text, Vec::new())
    }

    pub fn create_sent_thread_with_attachments(
        &mut self,
        account_id: &str,
        to_raw: &str,
        subject: &str,
        body_text: &str,
        attachments: Vec<Attachment>,
    ) -> Option<String> {
        let to_raw = to_raw.trim();
        let body_trimmed = body_text.trim();
        if to_raw.is_empty() || (body_trimmed.is_empty() && attachments.is_empty()) {
            return None;
        }

        let sender = self
            .account_by_id(account_id)
            .map(|a| Address::new(a.label.clone(), a.email.clone()))
            .unwrap_or_else(|| Address::from_email("me@local"));

        let recipients = crate::drafts::parse_address_list(to_raw);

        self.next_id += 1;
        let thread_id = format!("thr-{}", self.next_id);
        let msg_id = format!("msg-{}", self.next_id);
        let subj = if subject.trim().is_empty() {
            "(no subject)".to_string()
        } else {
            subject.trim().to_string()
        };
        let snippet = if body_trimmed.is_empty() {
            attachment_fallback_snippet(&attachments)
        } else {
            body_trimmed
                .lines()
                .next()
                .unwrap_or(body_trimmed)
                .to_string()
        };
        let body_blocks = if body_trimmed.is_empty() {
            Vec::new()
        } else {
            body_trimmed
                .split("\n\n")
                .map(|p| BodyBlock::Paragraph(p.trim().to_string()))
                .collect()
        };

        self.threads.insert(
            0,
            Thread {
                id: thread_id.clone(),
                account_id: account_id.to_string(),
                folder: FolderRole::Sent,
                imap_mailbox: None,
                subject: subj.clone(),
                snippet: snippet.clone(),
                last_timestamp: "now".to_string(),
                unread: false,
                flagged: false,
                messages: vec![Message {
                    id: msg_id,
                    from: sender,
                    to: recipients,
                    subject: subj,
                    snippet,
                    timestamp: "just now".to_string(),
                    body_blocks,
                    attachments,
                    folder: FolderRole::Sent,
                    ..Default::default()
                }],
            },
        );

        Some(thread_id)
    }
}

fn attachment_fallback_snippet(attachments: &[Attachment]) -> String {
    match attachments {
        [] => String::new(),
        [one] => format!("Attached: {}", one.filename),
        many => format!("Attached {} files", many.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "me@example.com";

    fn me() -> Vec<String> {
        vec!["Me@Example.com".to_string()]
    }

    fn msg(id: &str, from: &str, to: &[&str], cc: &[&str], folder: FolderRole) -> Message {
        Message {
            id: id.to_string(),
            from: Address::from_email(from),
            to: to.iter().map(|e| Address::from_email(*e)).collect(),
            cc: cc.iter().map(|e| Address::from_email(*e)).collect(),
            folder,
            ..Default::default()
        }
    }

    fn copy(row: &str, folder: FolderRole, mailbox: &str, uid: u32) -> MessageCopy {
        MessageCopy {
            row_id: row.to_string(),
            folder,
            imap_mailbox: Some(mailbox.to_string()),
            imap_uid: Some(uid),
        }
    }

    #[test]
    fn gmail_and_outlook_special_folders_share_roles() {
        assert_eq!(
            FolderRole::classify("[Gmail]/Spam", Some("/"), &[]),
            Some(FolderRole::Junk)
        );
        assert_eq!(FolderRole::classify("Junk", None, &[]), Some(FolderRole::Junk));
        assert_eq!(
            FolderRole::classify("Junk Email", None, &["Junk".to_string()]),
            Some(FolderRole::Junk)
        );
        assert_eq!(
            FolderRole::classify("INBOX.Junk", Some("."), &[]),
            Some(FolderRole::Junk)
        );
        assert_eq!(
            FolderRole::classify("[Gmail]/Starred", Some("/"), &["Flagged".to_string()]),
            Some(FolderRole::Flagged)
        );
        assert_eq!(
            FolderRole::classify(
                "[Gmail]/Important",
                Some("/"),
                &[r#"Extension("\\Important")"#.to_string()]
            ),
            Some(FolderRole::Important)
        );
        assert_eq!(FolderRole::classify("Notes", None, &[]), Some(FolderRole::Notes));
        assert_eq!(FolderRole::classify("Outbox", None, &[]), Some(FolderRole::Outbox));
        assert_eq!(
            FolderRole::classify("[Gmail]/Sent Mail", Some("/"), &["Sent".to_string()]),
            Some(FolderRole::Sent)
        );
        assert_eq!(
            FolderRole::classify("Sent Items", None, &[]),
            Some(FolderRole::Sent)
        );
        assert_eq!(
            FolderRole::classify("Deleted Items", None, &[]),
            Some(FolderRole::Trash)
        );
        assert_eq!(
            FolderRole::classify("[Gmail]/All Mail", Some("/"), &["All".to_string()]),
            Some(FolderRole::Archive)
        );

        assert!(FolderRole::is_hidden_mailbox("Sync Issues", Some("/")));
        assert!(FolderRole::is_hidden_mailbox("Sync Issues/Conflicts", Some("/")));
        assert!(FolderRole::is_hidden_mailbox(
            "Sync Issues/Local Failures",
            Some("/")
        ));
        assert!(FolderRole::is_hidden_mailbox(
            "Sync Issues/Server Failures",
            Some("/")
        ));
        assert_eq!(FolderRole::classify("Sync Issues/Conflicts", Some("/"), &[]), None);
        // A user folder that happens to be named Conflicts is still a folder.
        assert!(!FolderRole::is_hidden_mailbox("Conflicts", None));
        assert_eq!(FolderRole::classify("Conflicts", None, &[]), None);

        for name in ["Harp-L", "KDE", "openSUSE"] {
            assert_eq!(FolderRole::classify(name, None, &[]), None, "{name}");
            assert!(!FolderRole::is_hidden_mailbox(name, None), "{name}");
        }

        assert_eq!(
            FolderRole::Custom.resolved(Some("[Gmail]/Spam")),
            FolderRole::Junk
        );
        assert_eq!(FolderRole::Custom.resolved(Some("Harp-L")), FolderRole::Custom);
        assert_eq!(
            FolderRole::Inbox.resolved(Some("[Gmail]/Spam")),
            FolderRole::Inbox
        );
    }

    #[test]
    fn junk_stays_out_of_archive_and_important_stays_with_inbox() {
        let mut junk = msg("1", "a@x", &[ME], &[], FolderRole::Junk);
        junk.copies = vec![
            copy("1", FolderRole::Junk, "Junk", 1),
            copy("2", FolderRole::Archive, "Archive", 2),
        ];
        let t = thread(vec![junk]);
        assert!(t.in_folder(FolderRole::Junk));
        assert!(!t.in_folder(FolderRole::Archive));

        let mut inbox = msg("2", "a@x", &[ME], &[], FolderRole::Inbox);
        inbox.copies = vec![
            copy("1", FolderRole::Inbox, "INBOX", 1),
            copy("2", FolderRole::Important, "[Gmail]/Important", 2),
            copy("3", FolderRole::Archive, "[Gmail]/All Mail", 3),
        ];
        let t = thread(vec![inbox]);
        assert!(t.in_folder(FolderRole::Inbox));
        assert!(t.in_folder(FolderRole::Important));
        assert!(!t.in_folder(FolderRole::Archive));
    }

    fn thread(messages: Vec<Message>) -> Thread {
        let mut t = Thread {
            id: "acc::t".to_string(),
            account_id: "acc".to_string(),
            messages,
            ..Default::default()
        };
        t.refresh_state();
        t
    }

    #[test]
    fn reply_target_prefers_latest_foreign_message_and_reply_to() {
        let mut first = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        first.reply_to = vec![Address::from_email("list@example.com")];
        let mine = msg("2", ME, &["alice@example.com"], &[], FolderRole::Sent);
        let t = thread(vec![first, mine]);
        assert_eq!(t.reply_target(&me()).unwrap().email, "list@example.com");

        let second = msg("3", "bob@example.com", &[ME], &[], FolderRole::Inbox);
        let mut t = t;
        t.messages.insert(1, second);
        // Latest non-self message is bob's (our own reply comes after it).
        assert_eq!(t.reply_target(&me()).unwrap().email, "bob@example.com");
    }

    #[test]
    fn replies_quote_the_message_they_answer() {
        let mut first = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        first.body_blocks = vec![
            BodyBlock::Paragraph("Hello there.".into()),
            BodyBlock::Quote("older text".into()),
        ];
        first.sort_epoch = 1_800_000_000;
        let t = thread(vec![first]);
        let quote = t.reply_quote(&me()).unwrap();
        assert!(quote.starts_with("On "), "{quote}");
        assert!(quote.contains("alice@example.com> wrote:") || quote.contains("wrote:\n"));
        assert!(quote.contains("\n> Hello there.\n>\n> > older text"), "{quote}");
    }

    #[test]
    fn reply_target_falls_back_to_first_to_when_all_from_self() {
        let a = msg("1", ME, &["carol@example.com", "dave@example.com"], &[], FolderRole::Sent);
        let b = msg("2", "ME@example.com", &["erin@example.com"], &[], FolderRole::Sent);
        let t = thread(vec![a, b]);
        assert_eq!(t.reply_target(&me()).unwrap().email, "erin@example.com");
        assert!(thread(Vec::new()).reply_target(&me()).is_none());
    }

    #[test]
    fn reply_all_recipients_dedupes_and_drops_self_and_target() {
        let m = msg(
            "1",
            "alice@example.com",
            &[ME, "bob@example.com", "Alice@Example.com"],
            &["BOB@example.com", "carol@example.com", "me@EXAMPLE.com"],
            FolderRole::Inbox,
        );
        let t = thread(vec![m]);
        let emails: Vec<String> = t
            .reply_all_recipients(&me())
            .into_iter()
            .map(|a| a.email)
            .collect();
        assert_eq!(emails, vec!["bob@example.com", "carol@example.com"]);

        let mine = msg("2", ME, &["x@example.com", "y@example.com"], &["z@example.com"], FolderRole::Sent);
        let t = thread(vec![mine]);
        let emails: Vec<String> = t
            .reply_all_recipients(&me())
            .into_iter()
            .map(|a| a.email)
            .collect();
        assert_eq!(emails, vec!["y@example.com", "z@example.com"]);
    }

    #[test]
    fn reply_headers_chain_references() {
        let mut parent = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        parent.message_id = Some("p@x".to_string());
        parent.references = vec!["root@x".to_string(), "mid@x".to_string()];
        parent.in_reply_to = Some("mid@x".to_string());
        let local = msg("2", ME, &["alice@example.com"], &[], FolderRole::Sent);
        let t = thread(vec![parent.clone(), local]);
        assert_eq!(
            t.reply_headers(),
            (
                Some("p@x".to_string()),
                vec!["root@x".to_string(), "mid@x".to_string(), "p@x".to_string()]
            )
        );

        // No References: fall back to the parent's In-Reply-To.
        parent.references.clear();
        let t = thread(vec![parent]);
        assert_eq!(
            t.reply_headers(),
            (Some("p@x".to_string()), vec!["mid@x".to_string(), "p@x".to_string()])
        );

        let t = thread(vec![msg("3", "a@x", &[ME], &[], FolderRole::Inbox)]);
        assert_eq!(t.reply_headers(), (None, Vec::new()));
    }

    #[test]
    fn folder_membership_counts_any_message() {
        let inbox = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        let reply = msg("2", ME, &["alice@example.com"], &[], FolderRole::Sent);
        let t = thread(vec![inbox, reply]);
        assert!(t.in_folder(FolderRole::Inbox));
        assert!(t.in_folder(FolderRole::Sent));
        assert!(!t.in_folder(FolderRole::Archive));
        assert!(!t.in_folder(FolderRole::Trash));
        assert_eq!(t.folder, FolderRole::Sent);
    }

    #[test]
    fn all_mail_copies_do_not_put_inbox_threads_in_archive() {
        let mut m = msg("r1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        m.copies = vec![
            copy("r1", FolderRole::Inbox, "INBOX", 5),
            copy("r2", FolderRole::Archive, "[Gmail]/All Mail", 99),
        ];
        let t = thread(vec![m.clone()]);
        assert!(t.in_folder(FolderRole::Inbox));
        assert!(!t.in_folder(FolderRole::Archive));
        assert!(t.in_mailbox("[Gmail]/All Mail"));

        // Archived on Gmail: only the All Mail copy is left.
        m.copies.remove(0);
        m.folder = FolderRole::Archive;
        let t = thread(vec![m]);
        assert!(!t.in_folder(FolderRole::Inbox));
        assert!(t.in_folder(FolderRole::Archive));
    }

    #[test]
    fn trashed_messages_only_count_for_trash() {
        let mut m = msg("1", "alice@example.com", &[ME], &[], FolderRole::Trash);
        m.flagged = true;
        m.copies = vec![
            copy("1", FolderRole::Trash, "INBOX", 5),
            copy("2", FolderRole::Archive, "[Gmail]/All Mail", 9),
        ];
        let t = thread(vec![m]);
        assert!(t.in_folder(FolderRole::Trash));
        assert!(!t.in_folder(FolderRole::Archive));
        assert!(!t.in_folder(FolderRole::Flagged));
        assert!(!t.in_mailbox("[Gmail]/All Mail"));
        assert_eq!(t.folder, FolderRole::Trash);
    }

    fn store_with(t: Thread) -> MailStore {
        let account = Account {
            id: "acc".to_string(),
            label: "Me".to_string(),
            email: ME.to_string(),
            provider: ProviderKind::Imap,
            status: AccountStatus::Connected,
            identities: Vec::new(),
        };
        MailStore::new(vec![account], vec![t])
    }

    #[test]
    fn archive_from_inbox_leaves_sent_replies() {
        let mut inbox = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        inbox.unread = true;
        let reply = msg("2", ME, &["alice@example.com"], &[], FolderRole::Sent);
        let mut store = store_with(thread(vec![inbox, reply]));
        assert_eq!(store.unread_count(None, FolderRole::Inbox), 1);
        assert_eq!(store.account_unread_count("acc"), 1);

        let inbox_sel = FolderSelection::Role(FolderRole::Inbox);
        assert!(store.archive_thread("acc::t", &inbox_sel));
        let t = &store.threads[0];
        assert!(!t.in_folder(FolderRole::Inbox));
        assert!(t.in_folder(FolderRole::Archive));
        assert!(t.in_folder(FolderRole::Sent));
        assert!(!t.unread);
        assert!(
            store
                .filtered_threads_for_selection(None, &inbox_sel, FilterMode::All, "", None)
                .is_empty()
        );
        assert_eq!(
            store.filtered_threads(None, FolderRole::Sent, FilterMode::All, ""),
            vec![0]
        );
    }

    #[test]
    fn delete_moves_viewed_copies_then_purges_from_trash() {
        let inbox = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        let reply = msg("2", ME, &["alice@example.com"], &[], FolderRole::Sent);
        let mut store = store_with(thread(vec![inbox, reply]));

        assert!(store.delete_thread("acc::t", &FolderSelection::Role(FolderRole::Inbox)));
        let t = &store.threads[0];
        assert!(t.in_folder(FolderRole::Trash));
        assert!(t.in_folder(FolderRole::Sent));
        assert!(!t.in_folder(FolderRole::Inbox));

        let trash = FolderSelection::Role(FolderRole::Trash);
        assert!(store.delete_thread("acc::t", &trash));
        let t = &store.threads[0];
        assert_eq!(t.messages.len(), 1);
        assert!(!t.in_folder(FolderRole::Trash));
        assert!(t.in_folder(FolderRole::Sent));

        assert!(store.delete_thread("acc::t", &FolderSelection::Role(FolderRole::Sent)));
        assert!(store.delete_thread("acc::t", &trash));
        assert!(store.threads.is_empty());
    }

    #[test]
    fn custom_mailbox_membership_and_delete() {
        let mut m = msg("1", "alice@example.com", &[ME], &[], FolderRole::Archive);
        m.imap_mailbox = Some("Lists".to_string());
        m.unread = true;
        let mut store = store_with(thread(vec![m]));
        assert_eq!(store.custom_folder_unread_count("acc", "Lists"), 1);
        let sel = FolderSelection::Custom {
            account_id: "acc".to_string(),
            mailbox_name: "Lists".to_string(),
        };
        assert_eq!(
            store.filtered_threads_for_selection(None, &sel, FilterMode::All, "", None),
            vec![0]
        );
        assert!(store.delete_thread("acc::t", &sel));
        assert!(
            store
                .filtered_threads_for_selection(None, &sel, FilterMode::All, "", None)
                .is_empty()
        );
        assert!(store.threads[0].in_folder(FolderRole::Trash));
    }

    #[test]
    fn per_message_flags_roll_up_to_thread() {
        let mut a = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        a.unread = true;
        let b = msg("2", "bob@example.com", &[ME], &[], FolderRole::Inbox);
        let mut store = store_with(thread(vec![a, b]));
        assert!(store.threads[0].unread);
        store.mark_read("acc::t");
        assert!(store.threads[0].messages.iter().all(|m| !m.unread));
        assert_eq!(store.toggle_flagged("acc::t"), Some(true));
        assert!(store.threads[0].messages.iter().all(|m| m.flagged));
        assert!(store.threads[0].in_folder(FolderRole::Flagged));
        assert_eq!(store.toggle_unread("acc::t"), Some(true));
        assert!(store.threads[0].messages.iter().all(|m| m.unread));
    }

    #[test]
    fn visible_attachments_hide_referenced_inline_parts() {
        let mut m = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        m.raw_html = Some("<p><img src=\"CID:ii_ABC\"></p>".to_string());
        m.attachments = vec![
            Attachment {
                filename: "image.png".to_string(),
                content_id: Some("ii_abc".to_string()),
                inline: true,
                ..Default::default()
            },
            Attachment {
                filename: "unused.png".to_string(),
                content_id: Some("ii_zzz".to_string()),
                inline: true,
                ..Default::default()
            },
            Attachment {
                filename: "report.pdf".to_string(),
                ..Default::default()
            },
        ];
        let names: Vec<&str> = m
            .visible_attachments()
            .iter()
            .map(|a| a.filename.as_str())
            .collect();
        assert_eq!(names, vec!["unused.png", "report.pdf"]);
        let indexed: Vec<(usize, &str)> = m
            .visible_attachments_indexed()
            .iter()
            .map(|(idx, a)| (*idx, a.filename.as_str()))
            .collect();
        assert_eq!(indexed, vec![(1, "unused.png"), (2, "report.pdf")]);

        let t = thread(vec![m.clone()]);
        assert!(t.has_attachments());
        assert_eq!(t.attachment_count(), 2);

        m.raw_html = None;
        assert_eq!(m.visible_attachments().len(), 3);
    }

    #[test]
    fn attachment_only_reply_and_sent_thread_work_and_match_search() {
        let inbox = msg("1", "alice@example.com", &[ME], &[], FolderRole::Inbox);
        let mut store = store_with(thread(vec![inbox]));
        let pdf = Attachment {
            filename: "budget-2026.pdf".to_string(),
            mime_type: "application/pdf".to_string(),
            size_bytes: 2048,
            ..Default::default()
        };
        assert!(store.append_reply_with_attachments("acc::t", "", vec![pdf.clone()]).is_some());
        assert_eq!(store.threads[0].snippet, "Attached: budget-2026.pdf");
        assert!(store.threads[0].has_attachments());
        assert_eq!(
            store.filtered_threads(None, FolderRole::Inbox, FilterMode::All, "budget-2026"),
            vec![0]
        );

        let sent_id = store
            .create_sent_thread_with_attachments("acc", "bob@example.com", "Files", "  ", vec![pdf])
            .expect("sent thread");
        let sent = store.threads.iter().find(|t| t.id == sent_id).unwrap();
        assert_eq!(sent.snippet, "Attached: budget-2026.pdf");
        assert_eq!(sent.messages[0].attachments.len(), 1);
    }

    #[test]
    fn attachment_meta_deserializes_old_json() {
        let old = r#"[{"filename":"a.pdf","mime_type":"application/pdf","size_bytes":3}]"#;
        let parsed: Vec<Attachment> = serde_json::from_str(old).unwrap();
        assert_eq!(parsed[0].content_id, None);
        assert!(!parsed[0].inline);
    }

    #[test]
    fn full_date_spells_out_the_day_and_month() {
        let tz = jiff::tz::TimeZone::fixed(jiff::tz::offset(-5));
        let now = at(&tz, 2026, 11, 28, 9, 0);
        let epoch = at(&tz, 2026, 11, 27, 14, 3).timestamp().as_second();
        assert_eq!(
            format_full_date(epoch, &now),
            "Friday, November 27, 2026 at 14:03"
        );
        assert_eq!(format_full_date(i64::MAX, &now), "");
    }

    fn at(tz: &jiff::tz::TimeZone, y: i16, mo: i8, d: i8, h: i8, mi: i8) -> jiff::Zoned {
        jiff::civil::date(y, mo, d)
            .at(h, mi, 0, 0)
            .to_zoned(tz.clone())
            .unwrap()
    }

    #[test]
    fn timestamps_are_relative_and_local() {
        let tz = jiff::tz::TimeZone::fixed(jiff::tz::offset(-5));
        // Thursday 2026-11-26 15:00 local.
        let now = at(&tz, 2026, 11, 26, 15, 0);
        let epoch = |y, mo, d, h, mi| at(&tz, y, mo, d, h, mi).timestamp().as_second();

        assert_eq!(format_list_timestamp(epoch(2026, 11, 26, 14, 3), &now), "14:03");
        assert_eq!(format_list_timestamp(epoch(2026, 11, 26, 0, 5), &now), "00:05");
        assert_eq!(format_list_timestamp(epoch(2026, 11, 23, 9, 15), &now), "Mon 09:15");
        assert_eq!(format_list_timestamp(epoch(2026, 11, 20, 8, 0), &now), "Fri 08:00");
        assert_eq!(format_list_timestamp(epoch(2026, 11, 19, 8, 0), &now), "Nov 19");
        assert_eq!(format_list_timestamp(epoch(2026, 1, 3, 8, 0), &now), "Jan 3");
        assert_eq!(format_list_timestamp(epoch(2024, 11, 3, 14, 3), &now), "2024-11-03");
        // Later today / clock skew into tomorrow.
        assert_eq!(format_list_timestamp(epoch(2026, 11, 27, 9, 0), &now), "Nov 27");

        // 02:00 UTC on the 27th is still the 26th, 21:00, in UTC-5.
        let utc = jiff::civil::date(2026, 11, 27)
            .at(2, 0, 0, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_second();
        assert_eq!(format_list_timestamp(utc, &now), "21:00");

        assert_eq!(format_message_timestamp(epoch(2026, 11, 26, 14, 3), &now), "14:03");
        assert_eq!(format_message_timestamp(epoch(2026, 11, 23, 9, 15), &now), "Mon 09:15");
        assert_eq!(format_message_timestamp(epoch(2026, 11, 19, 8, 0), &now), "Nov 19 08:00");
        assert_eq!(
            format_message_timestamp(epoch(2024, 11, 3, 14, 3), &now),
            "2024-11-03 14:03"
        );
    }
}
