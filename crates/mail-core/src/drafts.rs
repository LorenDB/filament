//! Drafts written in the app: saved to the cache, replaced in place as they are
//! edited, uploaded to the server's Drafts folder, and removed when sent.
//!
//! Every draft has one stable Message-ID for its whole life, so the cached copy and
//! the server copies of any revision are the same message to the cache. A save
//! writes a new local row and reports the server copies it supersedes; the IMAP
//! worker uploads the latest row and deletes those.

use crate::imap_smtp::{self, generate_message_id};
use crate::mime::{ParsedAttachment, ParsedEmail, normalize_msg_id};
use crate::model::{Address, FolderRole};
use crate::provider::SendDraft;
use crate::storage::{
    MailDb, assign_thread_key, local_message_snippet, now_epoch_secs, write_message_row,
};
use crate::sync_state::delete_rows_by_id;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// What the composer holds.
#[derive(Debug, Clone, Default)]
pub struct DraftContent {
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body_text: String,
    pub attachments: Vec<ParsedAttachment>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
}

impl DraftContent {
    /// A message that failed to send, as the draft it is kept as: recipients (Bcc
    /// included), threading headers and all.
    pub fn from_send_draft(from: Address, draft: &SendDraft, attachments: Vec<ParsedAttachment>) -> Self {
        let list = |entries: &[String]| entries.iter().flat_map(|e| parse_address_list(e)).collect();
        Self {
            from,
            to: list(&draft.to),
            cc: list(&draft.cc),
            bcc: list(&draft.bcc),
            subject: draft.subject.clone(),
            body_text: draft.body_text.clone(),
            attachments,
            in_reply_to: draft.in_reply_to.clone(),
            references: draft.references.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDraft {
    /// Row id of the new cached draft.
    pub id: String,
    /// The draft's Message-ID, stable across saves.
    pub message_id: String,
    /// `(mailbox, uid)` of server copies this save supersedes.
    pub replaced_server: Vec<(String, u32)>,
}

/// A draft as the composer wants it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftText {
    pub body: String,
    pub bcc: Vec<Address>,
}

/// Splits a recipient field on commas that are outside quotes and angle brackets, and
/// reads each entry as `Name <addr>` or a bare address. Entries that are not valid
/// addresses are kept as typed, so half-written drafts lose nothing.
pub fn parse_address_list(field: &str) -> Vec<Address> {
    let mut parts = Vec::new();
    let mut start = 0;
    for sep in address_separators(field) {
        parts.push(&field[start..sep]);
        start = sep + 1;
    }
    parts.push(&field[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(parse_one_address)
        .collect()
}

/// Byte offsets of the commas and semicolons in a recipient field that separate
/// addresses: those outside quoted names and angle brackets.
pub fn address_separators(field: &str) -> Vec<usize> {
    let mut seps = Vec::new();
    let (mut depth, mut quoted, mut escaped) = (0i32, false, false);
    for (i, c) in field.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '<' if !quoted => depth += 1,
            '>' if !quoted => depth = (depth - 1).max(0),
            ',' | ';' if !quoted && depth == 0 => seps.push(i),
            _ => {}
        }
    }
    seps
}

fn parse_one_address(entry: &str) -> Address {
    if let Some((name, rest)) = entry.rsplit_once('<')
        && let Some(addr) = rest.strip_suffix('>')
        && addr.contains('@')
    {
        return Address::new(unquote_name(name), addr.trim());
    }
    Address::from_email(entry)
}

/// A display name as typed (`"Doe, John"` or `John`) without its quotes and escapes.
fn unquote_name(name: &str) -> String {
    let name = name.trim();
    let Some(inner) = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) else {
        return name.to_string();
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

/// One address as it goes in a recipient field or header: `Name <addr>`, with the name
/// quoted when it holds characters that would split or end the address, or the bare
/// address. [`parse_address_list`] reads it back.
pub fn format_recipient(address: &Address) -> String {
    match address.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) if name.contains([',', ';', '"', '<', '>', '(', ')', '[', ']', ':', '@', '\\']) => {
            format!(
                "\"{}\" <{}>",
                name.replace('\\', "\\\\").replace('"', "\\\""),
                address.email
            )
        }
        Some(name) => format!("{name} <{}>", address.email),
        None => address.email.clone(),
    }
}

/// The composer text for a list of addresses; the inverse of [`parse_address_list`].
pub fn format_address_list(list: &[Address]) -> String {
    list.iter().map(format_recipient).collect::<Vec<_>>().join(", ")
}

/// The entries of a recipient field (commas or semicolons outside quotes), each as
/// `Name <addr>` or a bare address, ready for [`SendDraft`] and SMTP. Entries that are
/// not addresses are kept as typed, so validation can report them.
pub fn split_recipients(field: &str) -> Vec<String> {
    parse_address_list(field).iter().map(format_recipient).collect()
}

impl DraftContent {
    fn recipients(list: &[Address]) -> Vec<String> {
        list.iter().map(format_recipient).collect()
    }

    /// The draft as an outgoing message for the server's Drafts folder. Recipients
    /// that are not valid addresses are left out of the copy on the server (the
    /// cached draft keeps them).
    pub fn to_send_draft(&self, account_id: &str, attachments: Vec<std::path::PathBuf>) -> SendDraft {
        let valid = |list: &[Address]| -> Vec<String> {
            Self::recipients(list)
                .into_iter()
                .filter(|a| a.parse::<lettre::message::Mailbox>().is_ok())
                .collect()
        };
        SendDraft {
            account_id: account_id.to_string(),
            to: valid(&self.to),
            cc: valid(&self.cc),
            bcc: valid(&self.bcc),
            subject: self.subject.clone(),
            body_text: self.body_text.clone(),
            body_html: None,
            attachments,
            in_reply_to: self.in_reply_to.clone(),
            references: self.references.clone(),
            identity: None,
            calendar: None,
        }
    }
}

impl MailDb {
    /// Saves `content` as the account's draft, replacing the cached draft `replaces`
    /// (and any other cached copy of the same draft). Pass the row id returned by the
    /// previous save, or a Drafts-folder message being edited.
    pub fn save_local_draft(
        &mut self,
        account_id: &str,
        replaces: Option<&str>,
        content: DraftContent,
    ) -> anyhow::Result<SavedDraft> {
        let id = self.unique_local_id("draft", account_id)?;
        let tx = self.conn.transaction()?;

        let mut message_id: Option<String> = None;
        let mut doomed: Vec<String> = Vec::new();
        let mut replaced_server = Vec::new();
        if let Some(row) = replaces {
            let found: Option<(Option<String>, String, i64)> = tx
                .query_row(
                    "SELECT message_id, imap_mailbox, imap_uid FROM messages
                     WHERE id = ?1 AND account_id = ?2 AND folder = 'drafts'",
                    params![row, account_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((mid, _, _)) = found {
                message_id = mid;
                doomed.push(row.to_string());
            }
        }
        if let Some(mid) = &message_id {
            let mut stmt = tx.prepare(
                "SELECT id FROM messages WHERE account_id = ?1 AND message_id = ?2 AND folder = 'drafts'",
            )?;
            for other in stmt.query_map(params![account_id, mid], |r| r.get::<_, String>(0))? {
                let other = other?;
                if !doomed.contains(&other) {
                    doomed.push(other);
                }
            }
        }
        for row in &doomed {
            let loc: (String, i64) = tx.query_row(
                "SELECT imap_mailbox, imap_uid FROM messages WHERE id = ?1",
                params![row],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if !loc.0.is_empty() && loc.1 > 0 {
                replaced_server.push((loc.0, loc.1 as u32));
            }
        }
        delete_rows_by_id(&tx, &doomed)?;

        let message_id = message_id
            .and_then(|m| normalize_msg_id(&m))
            .unwrap_or_else(|| generate_message_id(&content.from.email));

        let body_blocks = if content.body_text.trim().is_empty() && !content.attachments.is_empty() {
            Vec::new()
        } else {
            crate::mime::text_to_body_blocks(&content.body_text)
        };
        let threaded = content.in_reply_to.is_some() || !content.references.is_empty();
        let email = ParsedEmail {
            id: id.clone(),
            account_id: account_id.to_string(),
            folder: FolderRole::Drafts,
            imap_mailbox: String::new(),
            imap_uid: 0,
            message_id: Some(message_id.clone()),
            in_reply_to: content.in_reply_to.clone(),
            references: content.references.clone(),
            thread_key: format!("draft:{message_id}"),
            subject: if content.subject.trim().is_empty() {
                "(no subject)".to_string()
            } else {
                content.subject.clone()
            },
            snippet: local_message_snippet(&content.body_text, &content.attachments),
            from: content.from.clone(),
            to: content.to.clone(),
            cc: content.cc.clone(),
            bcc: content.bcc.clone(),
            reply_to: Vec::new(),
            timestamp: "draft".to_string(),
            sort_epoch: now_epoch_secs(),
            unread: false,
            flagged: false,
            body_blocks,
            raw_html: None,
            has_remote_images: false,
            attachments: content.attachments,
            unsubscribe: None,
            delivered_to: Vec::new(),
        };
        let thread_key = if threaded {
            assign_thread_key(&tx, &email)?
        } else {
            email.thread_key.clone()
        };
        write_message_row(&tx, &email, &thread_key)?;
        tx.execute(
            "UPDATE messages SET draft_text = ?1 WHERE id = ?2",
            params![content.body_text, id],
        )?;
        tx.commit()?;
        Ok(SavedDraft { id, message_id, replaced_server })
    }

    /// Removes a draft (every cached copy of it) and returns its server copies,
    /// which the caller deletes. Used when a draft is sent or discarded.
    pub fn discard_draft(&mut self, account_id: &str, row_id: &str) -> anyhow::Result<Vec<(String, u32)>> {
        let tx = self.conn.transaction()?;
        let mid: Option<String> = tx
            .query_row(
                "SELECT message_id FROM messages WHERE id = ?1 AND account_id = ?2 AND folder = 'drafts'",
                params![row_id, account_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let mut ids = vec![row_id.to_string()];
        if let Some(mid) = &mid {
            let mut stmt = tx.prepare(
                "SELECT id FROM messages WHERE account_id = ?1 AND message_id = ?2 AND folder = 'drafts'",
            )?;
            for other in stmt.query_map(params![account_id, mid], |r| r.get::<_, String>(0))? {
                let other = other?;
                if !ids.contains(&other) {
                    ids.push(other);
                }
            }
        }
        let mut server = Vec::new();
        for id in &ids {
            let loc: Option<(String, i64)> = tx
                .query_row(
                    "SELECT imap_mailbox, imap_uid FROM messages WHERE id = ?1 AND folder = 'drafts'",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((mb, uid)) = loc
                && !mb.is_empty()
                && uid > 0
            {
                server.push((mb, uid as u32));
            }
        }
        delete_rows_by_id(&tx, &ids)?;
        tx.commit()?;
        Ok(server)
    }

    /// The text of a draft as typed, and its Bcc, for reopening it. `None` for a
    /// message that is not a draft written here (the caller falls back to its blocks).
    pub fn draft_text(&self, row_id: &str) -> anyhow::Result<Option<DraftText>> {
        let found: Option<(Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT draft_text, bcc_json FROM messages WHERE id = ?1",
                params![row_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(found.and_then(|(text, bcc)| {
            Some(DraftText {
                body: text?,
                bcc: serde_json::from_str(&bcc).unwrap_or_default(),
            })
        }))
    }

    /// Message-IDs of the account's cached drafts that have no copy on the server yet.
    pub fn unuploaded_drafts(&self, account_id: &str) -> anyhow::Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT message_id FROM messages
             WHERE account_id = ?1 AND folder = 'drafts' AND imap_mailbox = ''
               AND imap_uid <= 0 AND message_id IS NOT NULL
               AND draft_text IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![account_id], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Reads the newest not-yet-uploaded cached copy of a draft as an outgoing
    /// message, for the worker to append to the Drafts folder. Returns the cached row
    /// id and the raw message, or `None` when the draft has gone (sent, discarded).
    pub fn pending_draft_raw(
        &self,
        cfg: &crate::config::AccountConfig,
        message_id: &str,
    ) -> anyhow::Result<Option<(String, Vec<u8>)>> {
        type Row = (String, String, String, String, String, String, Option<String>, Option<String>, String);
        let row: Option<Row> = self
            .conn
            .query_row(
                "SELECT id, to_json, cc_json, bcc_json, subject, draft_text, in_reply_to, references_hdr,
                        from_json
                 FROM messages
                 WHERE account_id = ?1 AND message_id = ?2 AND folder = 'drafts'
                   AND imap_mailbox = '' AND imap_uid <= 0 AND draft_text IS NOT NULL
                 ORDER BY sort_epoch DESC LIMIT 1",
                params![cfg.id, message_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, to, cc, bcc, subject, body, in_reply_to, refs, from)) = row else {
            return Ok(None);
        };
        let from: Address = serde_json::from_str(&from).unwrap_or_default();
        let list = |json: &str| -> Vec<Address> { serde_json::from_str(json).unwrap_or_default() };
        let attachments: Vec<(String, String, Vec<u8>)> = self.load_all_attachments_for_message(&id)?;
        let content = DraftContent {
            from: Address::default(),
            to: list(&to),
            cc: list(&cc),
            bcc: list(&bcc),
            subject: if subject == "(no subject)" { String::new() } else { subject },
            body_text: body,
            attachments: Vec::new(),
            in_reply_to,
            references: refs
                .map(|r| r.split_whitespace().map(str::to_string).collect())
                .unwrap_or_default(),
        };
        let mut draft = content.to_send_draft(&cfg.id, Vec::new());
        // The server's copy is from the alias the draft is written from.
        draft.identity = cfg.alias_identity(&from.email);
        let message =
            imap_smtp::build_outgoing_message_with_parts(cfg, &draft, message_id, &attachments)?;
        Ok(Some((id, message.formatted())))
    }
}

/// A reply typed in the reading pane and not yet sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyDraft {
    pub thread_id: String,
    pub body: String,
    pub attachments: Vec<String>,
    /// Recipients, subject and quote kept after a trip through the full composer.
    /// `None` is an ordinary reply.
    pub compose: Option<ReplyCompose>,
}

/// What the full composer added to a reply in the reading pane.
///
/// `body` on the reply draft is the text shown in the reply box. When `suffix`
/// is set it is appended on send (the signature and the quoted message). When
/// `suffix` is `None`, `body` is the whole message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReplyCompose {
    pub account_id: String,
    pub to: String,
    #[serde(default)]
    pub cc: String,
    #[serde(default)]
    pub bcc: String,
    #[serde(default)]
    pub show_cc: bool,
    #[serde(default)]
    pub show_bcc: bool,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub rich_html: bool,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
    #[serde(default)]
    pub suffix: Option<String>,
    /// The address it is sent from, one of the account's; empty for the account's own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
}

impl MailDb {
    /// Keeps the unsent quick-reply text for a conversation; an empty reply with no
    /// attachments removes it.
    pub fn save_reply_draft(
        &self,
        thread_id: &str,
        account_id: &str,
        body: &str,
        attachments: &[String],
        compose: Option<&ReplyCompose>,
    ) -> anyhow::Result<()> {
        if body.trim().is_empty() && attachments.is_empty() && compose.is_none() {
            return self.delete_reply_draft(thread_id);
        }
        let compose_json = compose.map(serde_json::to_string).transpose()?;
        self.conn.execute(
            "INSERT INTO reply_drafts (thread_id, account_id, body, attachments_json, compose_json, updated_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(thread_id) DO UPDATE SET
                body = excluded.body,
                attachments_json = excluded.attachments_json,
                compose_json = excluded.compose_json,
                updated_epoch = excluded.updated_epoch",
            params![
                thread_id,
                account_id,
                body,
                serde_json::to_string(attachments)?,
                compose_json,
                now_epoch_secs()
            ],
        )?;
        Ok(())
    }

    pub fn delete_reply_draft(&self, thread_id: &str) -> anyhow::Result<()> {
        self.conn
            .execute("DELETE FROM reply_drafts WHERE thread_id = ?1", params![thread_id])?;
        Ok(())
    }

    pub fn load_reply_drafts(&self) -> anyhow::Result<Vec<ReplyDraft>> {
        let mut stmt = self.conn.prepare(
            "SELECT thread_id, body, attachments_json, compose_json FROM reply_drafts",
        )?;
        let rows = stmt.query_map([], |r| {
            let compose = r
                .get::<_, Option<String>>(3)?
                .and_then(|json| serde_json::from_str(&json).ok());
            Ok(ReplyDraft {
                thread_id: r.get(0)?,
                body: r.get(1)?,
                attachments: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                compose,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::MailDb;

    fn db() -> (MailDb, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "filamentmail-drafts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        (MailDb::open(&dir.join("mail.db")).unwrap(), dir)
    }

    fn content(body: &str) -> DraftContent {
        DraftContent {
            from: Address::new("Me", "me@example.com"),
            to: vec![Address::from_email("a@example.com")],
            bcc: vec![Address::from_email("hidden@example.com")],
            subject: "Hello".into(),
            body_text: body.into(),
            ..Default::default()
        }
    }

    #[test]
    fn address_lists_split_outside_quotes_and_keep_junk() {
        let list = parse_address_list("\"Doe, Jo\" <jo@x.org>, b@y.org; half-typed");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0], Address::new("Doe, Jo", "jo@x.org"));
        assert_eq!(list[1], Address::from_email("b@y.org"));
        assert_eq!(list[2], Address::from_email("half-typed"));
    }

    #[test]
    fn separators_outside_quotes_and_brackets_are_found() {
        let field = "\"Doe, Jo\" <jo@x.org>, b@y.org; \"a \\\" , b\" <c@d.e>,";
        let seps = address_separators(field);
        assert_eq!(seps.iter().map(|&i| &field[i..=i]).collect::<Vec<_>>(), [",", ";", ","]);
        assert_eq!(seps[0], field.find(">,").unwrap() + 1);
        assert_eq!(seps.last(), Some(&(field.len() - 1)));
        assert!(address_separators("\"Doe, Jo").is_empty(), "an open quote holds the comma");
        assert!(address_separators("Jo <a,b").is_empty(), "so does an open bracket");
    }

    #[test]
    fn recipients_with_commas_in_names_validate_and_round_trip() {
        let field = "\"Doe, John\" <j@x.com>, a@b.c; c@d.e";
        assert!(imap_smtp::invalid_recipients(field).is_empty());
        let parts = split_recipients(field);
        assert_eq!(parts, vec!["\"Doe, John\" <j@x.com>", "a@b.c", "c@d.e"]);
        // What SMTP gets keeps the name, quoted.
        let mb: lettre::message::Mailbox = parts[0].parse().unwrap();
        assert_eq!(mb.name.as_deref(), Some("Doe, John"));
        assert_eq!(mb.email.to_string(), "j@x.com");
        assert_eq!(mb.to_string(), "\"Doe, John\" <j@x.com>");
        // Names with quotes, and plain names, survive format/parse.
        let list = vec![
            Address::new("Doe, \"JJ\" John", "j@x.com"),
            Address::new("Sam Q. Public", "s@x.com"),
            Address::from_email("a@b.c"),
        ];
        assert_eq!(parse_address_list(&format_address_list(&list)), list);
        assert!(format_address_list(&list).contains("Sam Q. Public <s@x.com>"));
        let _: lettre::message::Mailbox = format_recipient(&list[0]).parse().unwrap();
        let _: lettre::message::Mailbox = format_recipient(&list[1]).parse().unwrap();
    }

    #[test]
    fn invalid_recipients_still_rejects_garbage() {
        assert_eq!(
            imap_smtp::invalid_recipients("\"Doe, John\" <j@x.com>, nope; Sam <sam@x.com>, also nope"),
            vec!["nope".to_string(), "also nope".to_string()]
        );
        assert_eq!(imap_smtp::invalid_recipients("\"Doe, John\" <j@x.com"), vec!["\"Doe, John\" <j@x.com"]);
        assert!(imap_smtp::invalid_recipients(" , ; ").is_empty());
    }

    #[test]
    fn a_failed_send_kept_as_a_draft_keeps_bcc_and_threading() {
        let (mut db, dir) = db();
        let sent = SendDraft {
            account_id: "acc".into(),
            to: vec!["\"Doe, John\" <j@x.com>".into()],
            cc: vec!["c@x.com".into()],
            bcc: vec!["\"Hid, Den\" <hidden@x.com>".into()],
            subject: "Re: Plans".into(),
            body_text: "hello".into(),
            body_html: None,
            attachments: Vec::new(),
            in_reply_to: Some("<parent@x.com>".into()),
            references: vec!["<root@x.com>".into(), "<parent@x.com>".into()],
            identity: None,
            calendar: None,
        };
        let from = Address::new("Me", "me@example.com");
        let id = db
            .record_local_draft_content("acc", DraftContent::from_send_draft(from, &sent, Vec::new()))
            .unwrap();
        let threads = db.load_threads().unwrap();
        let msg = threads
            .iter()
            .flat_map(|t| &t.messages)
            .find(|m| m.id == id)
            .expect("draft cached");
        assert_eq!(msg.to, vec![Address::new("Doe, John", "j@x.com")]);
        assert_eq!(msg.cc, vec![Address::from_email("c@x.com")]);
        assert_eq!(msg.in_reply_to.as_deref(), Some("parent@x.com")); // stored without brackets
        assert_eq!(msg.references, vec!["root@x.com".to_string(), "parent@x.com".to_string()]);
        let text = db.draft_text(&id).unwrap().unwrap();
        assert_eq!(text.bcc, vec![Address::new("Hid, Den", "hidden@x.com")]);
        assert_eq!(text.body, "hello");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_again_replaces_the_draft_and_keeps_text_and_bcc() {
        let (mut db, dir) = db();
        let first = db.save_local_draft("acc", None, content("one\ntwo")).unwrap();
        let second = db.save_local_draft("acc", Some(&first.id), content("one\ntwo\nthree")).unwrap();
        assert_eq!(first.message_id, second.message_id);
        assert!(second.replaced_server.is_empty());
        let threads = db.load_threads().unwrap();
        let drafts: Vec<_> = threads
            .iter()
            .flat_map(|t| &t.messages)
            .filter(|m| m.folder == FolderRole::Drafts)
            .collect();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].bcc, vec![Address::from_email("hidden@example.com")]);
        let text = db.draft_text(&second.id).unwrap().unwrap();
        assert_eq!(text.body, "one\ntwo\nthree");
        assert_eq!(db.unuploaded_drafts("acc").unwrap(), vec![second.message_id.clone()]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_server_copy_is_superseded_and_discard_reports_it() {
        let (mut db, dir) = db();
        let saved = db.save_local_draft("acc", None, content("v1")).unwrap();
        db.bind_local_row_to_server(&saved.id, "acc", "Drafts", 7).unwrap();
        let bound = "acc:Drafts:7".to_string();
        let again = db.save_local_draft("acc", Some(&bound), content("v2")).unwrap();
        assert_eq!(again.replaced_server, vec![("Drafts".to_string(), 7)]);
        db.bind_local_row_to_server(&again.id, "acc", "Drafts", 8).unwrap();
        let gone = db.discard_draft("acc", "acc:Drafts:8").unwrap();
        assert_eq!(gone, vec![("Drafts".to_string(), 8)]);
        assert!(db.load_threads().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_worker_builds_the_draft_with_bcc_and_attachments() {
        let (mut db, dir) = db();
        let mut c = content("body");
        c.attachments = vec![ParsedAttachment {
            meta: crate::model::Attachment {
                filename: "a.txt".into(),
                mime_type: "text/plain".into(),
                size_bytes: 3,
                content_id: None,
                inline: false,
            },
            bytes: b"hey".to_vec(),
        }];
        let saved = db.save_local_draft("acc", None, c).unwrap();
        let cfg = crate::config::AccountConfig::imap_preset("acc", "me@example.com");
        let (id, raw) = db.pending_draft_raw(&cfg, &saved.message_id).unwrap().unwrap();
        assert_eq!(id, saved.id);
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("Bcc: hidden@example.com"));
        assert!(text.contains("a.txt"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_draft_keeps_the_alias_it_is_written_from() {
        let (mut db, dir) = db();
        let mut c = content("from the help desk");
        c.from = Address::new("Example Support", "support@example.com");
        let first = db.save_local_draft("acc", None, c.clone()).unwrap();
        c.body_text = "edited".into();
        let saved = db.save_local_draft("acc", Some(&first.id), c).unwrap();
        let threads = db.load_threads().unwrap();
        let draft = threads
            .iter()
            .flat_map(|t| &t.messages)
            .find(|m| m.id == saved.id)
            .unwrap();
        assert_eq!(draft.from, Address::new("Example Support", "support@example.com"));

        // The copy for the server's Drafts folder is from the alias too, while it is
        // still one of the account's.
        let mut cfg = crate::config::AccountConfig::imap_preset("acc", "me@example.com");
        cfg.identities = vec![crate::identity::Identity {
            name: Some("Example Support".into()),
            ..crate::identity::Identity::new("support@example.com")
        }];
        let (_, raw) = db.pending_draft_raw(&cfg, &saved.message_id).unwrap().unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("From: \"Example Support\" <support@example.com>")
            || text.contains("From: Example Support <support@example.com>"), "{text}");
        cfg.identities.clear();
        let (_, raw) = db.pending_draft_raw(&cfg, &saved.message_id).unwrap().unwrap();
        assert!(String::from_utf8_lossy(&raw).contains("From: me@example.com"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reply_drafts_round_trip_and_empty_ones_vanish() {
        let (db, dir) = db();
        db.save_reply_draft("acc::t", "acc", "hi", &["/tmp/x".into()], None).unwrap();
        assert_eq!(db.load_reply_drafts().unwrap().len(), 1);
        db.save_reply_draft("acc::t", "acc", "  ", &[], None).unwrap();
        assert!(db.load_reply_drafts().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reply_drafts_keep_full_composer_fields() {
        let (db, dir) = db();
        let compose = ReplyCompose {
            account_id: "acc".into(),
            to: "sam@example.com".into(),
            cc: "ada@example.com".into(),
            bcc: String::new(),
            show_cc: true,
            show_bcc: false,
            subject: "Re: Hello".into(),
            rich_html: true,
            in_reply_to: Some("m@x".into()),
            references: vec!["m@x".into()],
            suffix: Some("\n\n> earlier".into()),
            from: "support@example.com".into(),
        };
        db.save_reply_draft("acc::t", "acc", "Thanks", &[], Some(&compose)).unwrap();
        let loaded = db.load_reply_drafts().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].body, "Thanks");
        assert_eq!(loaded[0].compose, Some(compose));
        // An empty reply box still keeps a message whose quote or recipients remain.
        db.save_reply_draft(
            "acc::t",
            "acc",
            "  ",
            &[],
            Some(&ReplyCompose {
                account_id: "acc".into(),
                to: "sam@example.com".into(),
                ..ReplyCompose::default()
            }),
        )
        .unwrap();
        assert!(db.load_reply_drafts().unwrap()[0].compose.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }
}
