//! Mail waiting to be sent: the Outbox.
//!
//! Send puts a message here once its undo window has passed, and Send later puts
//! it here with a time. The message is built in full first: the bytes SMTP gets
//! (without the Bcc header), every envelope recipient (Bcc included), and the
//! copy for Sent (with the Bcc header). What goes out later is exactly what was
//! written, even if an attached file has since moved, and nothing is lost when
//! the app closes or the network is down. Each row is in one state:
//!
//! - `waiting`: due at `send_at` (NULL: as soon as possible), and not before
//!   `next_try` after a failed try;
//! - `sending`: handed to SMTP. It is marked before the attempt, so a row still
//!   `sending` when the app starts again was interrupted and may have gone out: it
//!   is sent again only once the Sent folder shows it did not
//!   ([`interrupted_verdict`]);
//! - `sent`: SMTP accepted it; the app records the Sent copy, then removes the row;
//! - `held`: the account needs the person (a refused sign-in, an untrusted
//!   certificate); tried again once the account gets through;
//! - `failed`: refused for good (a 5xx reply), out of tries, or interrupted where
//!   the Sent folder can't tell whether it went out. Shown with the reason until
//!   the person sends it again, edits or deletes it.
//!
//! The rows hold whole messages, so bug reports and Filament MCP never read this
//! table.

use crate::account_problem::{self, ProblemKind};
use crate::storage::MailDb;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

/// After this many temporary failures in a row (the server said "not now", or
/// something unexpected), a message stops being retried and shows as failed.
/// An unreachable server is waited out however long it takes.
pub const MAX_TEMPORARY_ATTEMPTS: u32 = 8;

/// What the person is told about a message that was being sent when the app
/// stopped, when its account's server doesn't file sent mail itself.
pub const INTERRUPTED_TEXT: &str = "Filament Mail closed while sending this, so it may \
    already have gone out. Check with the recipients, or send it again.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutboxState {
    Waiting,
    Sending,
    Sent,
    Held,
    Failed,
}

impl OutboxState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Held => "held",
            Self::Failed => "failed",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "sending" => Self::Sending,
            "sent" => Self::Sent,
            "held" => Self::Held,
            "failed" => Self::Failed,
            _ => Self::Waiting,
        }
    }
}

/// Why the last try failed, and so what happens next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SendFailure {
    /// The network or the server could not be reached: tried again with backoff,
    /// and at once when the network comes back, however long it takes.
    Unreachable,
    /// The server said "not now" (a 4xx reply), or something unexpected went
    /// wrong: tried again with backoff, [`MAX_TEMPORARY_ATTEMPTS`] times.
    Temporary,
    /// The account needs the person: a refused sign-in, a missing password, an
    /// untrusted certificate. Held until the account gets through again.
    Account,
    /// The server refused the message for good (a 5xx reply).
    Rejected,
    /// The app stopped while sending, and whether it went out is unknown.
    Interrupted,
}

impl SendFailure {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Temporary => "temporary",
            Self::Account => "account",
            Self::Rejected => "rejected",
            Self::Interrupted => "interrupted",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "unreachable" => Self::Unreachable,
            "temporary" => Self::Temporary,
            "account" => Self::Account,
            "rejected" => Self::Rejected,
            "interrupted" => Self::Interrupted,
            _ => return None,
        })
    }
}

/// Sorts a failed send's error text: a sign-in or certificate problem waits for
/// the account, an unreachable server is waited out, a permanent SMTP reply (5xx)
/// fails, and the rest is retried a few times.
pub fn classify_send_error(text: &str, oauth: bool) -> SendFailure {
    let problem = account_problem::classify_text(text, oauth);
    if problem.needs_sign_in()
        || matches!(
            problem.kind,
            ProblemKind::CertificateUntrusted
                | ProblemKind::LoginMethodRejected
                | ProblemKind::ServerSettings
                | ProblemKind::KeyringUnavailable
        )
    {
        return SendFailure::Account;
    }
    let lower = text.to_lowercase();
    if problem.kind == ProblemKind::Unreachable
        || lower.contains("network error")
        || lower.contains("connection error")
    {
        return SendFailure::Unreachable;
    }
    if problem.kind == ProblemKind::ServerTemporary || lower.contains("transient error") {
        return SendFailure::Temporary;
    }
    if lower.contains("permanent error") {
        return SendFailure::Rejected;
    }
    SendFailure::Temporary
}

/// Seconds to wait before try number `attempts + 1`: half a minute, then
/// doubling, at most half an hour.
pub fn retry_delay_secs(attempts: u32) -> i64 {
    let doublings = attempts.saturating_sub(1).min(6);
    (30_i64 << doublings).min(30 * 60)
}

/// What to do with a message the app was sending when it stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupted {
    /// The Sent folder has it: it went out.
    AlreadySent,
    /// The server files every sent message and has no copy: send it again.
    SendAgain,
    /// Nothing can tell: ask the person.
    AskUser,
    /// The server could not be asked right now: ask again later.
    CheckLater,
}

/// Decides about an interrupted send. `in_cache`: the cached Sent folder has the
/// Message-ID. `server_files_sent`: the provider files every SMTP-submitted
/// message in Sent itself, so a copy there is proof either way. `on_server`: the
/// answer of searching that Sent folder for the Message-ID (`Err` when it could
/// not be asked; `None` when it wasn't).
pub fn interrupted_verdict(
    in_cache: bool,
    server_files_sent: bool,
    on_server: Option<Result<bool, ()>>,
) -> Interrupted {
    if in_cache {
        return Interrupted::AlreadySent;
    }
    if !server_files_sent {
        // The app files the Sent copy only after SMTP accepted the message, and a
        // crash in between leaves no trace anywhere.
        return Interrupted::AskUser;
    }
    match on_server {
        Some(Ok(true)) => Interrupted::AlreadySent,
        Some(Ok(false)) => Interrupted::SendAgain,
        Some(Err(())) | None => Interrupted::CheckLater,
    }
}

/// What the composer had, kept with a waiting message so Edit can bring it back
/// and the Sent copy can be recorded once it goes out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutboxDraft {
    /// The alias it goes out as; empty for the account's own address.
    pub from: String,
    /// The address fields as written (comma-separated).
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub show_cc: bool,
    pub show_bcc: bool,
    /// The subject sent ("(no subject)" when it was left empty).
    pub subject: String,
    /// The text sent (Markdown), signature and quote included.
    pub body: String,
    pub rich_html: bool,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// The files attached, as picked. Their bytes are in the message.
    pub attachments: Vec<String>,
    /// The composer's kind (`new`, `reply`, `reply_all`, `forward`, `draft`).
    pub kind: String,
    /// A reply sent from a conversation's reply box: that conversation, the
    /// thread key its Sent copy joins, and the text typed in the box.
    pub reply_thread: Option<String>,
    pub thread_key: Option<String>,
    pub reply_text: Option<String>,
}

/// A message built and ready for the Outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOutboxMessage {
    pub account_id: String,
    /// The Message-ID header value, without angle brackets.
    pub message_id: String,
    /// The bytes handed to SMTP: no Bcc header.
    pub raw: Vec<u8>,
    /// The copy for Sent, with the Bcc header; `None` when there is no Bcc (the
    /// copy is `raw`).
    pub sent_copy: Option<Vec<u8>>,
    /// MAIL FROM: the account's own address.
    pub envelope_from: String,
    /// RCPT TO: every recipient, Bcc included.
    pub recipients: Vec<String>,
    pub draft: OutboxDraft,
    /// Unix seconds to send at; `None` as soon as possible.
    pub send_at: Option<i64>,
}

/// A row of the Outbox, without the message bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    pub id: i64,
    pub account_id: String,
    pub message_id: String,
    pub envelope_from: String,
    pub recipients: Vec<String>,
    pub draft: OutboxDraft,
    pub send_at: Option<i64>,
    pub state: OutboxState,
    pub failure: Option<SendFailure>,
    pub last_error: Option<String>,
    pub attempts: u32,
    pub next_try: Option<i64>,
    pub created: i64,
}

impl OutboxEntry {
    /// When a waiting message is next due (Unix seconds); `None` for one that is
    /// not waiting.
    pub fn due_at(&self) -> Option<i64> {
        (self.state == OutboxState::Waiting).then(|| {
            self.send_at
                .unwrap_or(i64::MIN)
                .max(self.next_try.unwrap_or(i64::MIN))
        })
    }

    pub fn is_due(&self, now: i64) -> bool {
        self.due_at().is_some_and(|due| due <= now)
    }

    /// Scheduled for a time still ahead.
    pub fn is_scheduled(&self, now: i64) -> bool {
        self.state == OutboxState::Waiting && self.send_at.is_some_and(|at| at > now)
    }
}

/// The bytes of a waiting message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxPayload {
    /// What SMTP gets.
    pub raw: Vec<u8>,
    /// What Sent keeps (with the Bcc header).
    pub sent_copy: Vec<u8>,
}

/// Creates the `outbox` table (part of schema version 10).
pub(crate) fn create_table(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS outbox (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            account_id TEXT NOT NULL,
            message_id TEXT NOT NULL,
            raw BLOB NOT NULL,
            sent_copy BLOB,
            envelope_from TEXT NOT NULL,
            recipients_json TEXT NOT NULL,
            draft_json TEXT NOT NULL,
            send_at INTEGER,
            state TEXT NOT NULL DEFAULT 'waiting',
            failure TEXT,
            last_error TEXT,
            attempts INTEGER NOT NULL DEFAULT 0,
            next_try INTEGER,
            created INTEGER NOT NULL
         );",
    )?;
    Ok(())
}

const ENTRY_COLUMNS: &str =
    "id, account_id, message_id, envelope_from, recipients_json, draft_json,
     send_at, state, failure, last_error, attempts, next_try, created";

fn entry_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxEntry> {
    let recipients: String = row.get(4)?;
    let draft: String = row.get(5)?;
    Ok(OutboxEntry {
        id: row.get(0)?,
        account_id: row.get(1)?,
        message_id: row.get(2)?,
        envelope_from: row.get(3)?,
        recipients: serde_json::from_str(&recipients).unwrap_or_default(),
        draft: serde_json::from_str(&draft).unwrap_or_default(),
        send_at: row.get(6)?,
        state: OutboxState::parse(&row.get::<_, String>(7)?),
        failure: row
            .get::<_, Option<String>>(8)?
            .as_deref()
            .and_then(SendFailure::parse),
        last_error: row.get(9)?,
        attempts: u32::try_from(row.get::<_, i64>(10)?).unwrap_or(0),
        next_try: row.get(11)?,
        created: row.get(12)?,
    })
}

impl MailDb {
    /// Puts a built message in the Outbox, waiting. Returns its id.
    pub fn outbox_add(&self, msg: &NewOutboxMessage, now: i64) -> anyhow::Result<i64> {
        self.conn.execute(
            "INSERT INTO outbox (account_id, message_id, raw, sent_copy, envelope_from,
                recipients_json, draft_json, send_at, state, attempts, created)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'waiting', 0, ?9)",
            params![
                msg.account_id,
                msg.message_id,
                msg.raw,
                msg.sent_copy,
                msg.envelope_from,
                serde_json::to_string(&msg.recipients)?,
                serde_json::to_string(&msg.draft)?,
                msg.send_at,
                now,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Every message in the Outbox, the soonest first (scheduled ones by their
    /// time, the rest in the order they were sent).
    pub fn outbox_entries(&self) -> anyhow::Result<Vec<OutboxEntry>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS} FROM outbox ORDER BY COALESCE(send_at, created), id"
        ))?;
        let rows = stmt.query_map([], entry_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn outbox_entry(&self, id: i64) -> anyhow::Result<Option<OutboxEntry>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {ENTRY_COLUMNS} FROM outbox WHERE id = ?1"),
                params![id],
                entry_from_row,
            )
            .optional()?)
    }

    /// The bytes of message `id`.
    pub fn outbox_payload(&self, id: i64) -> anyhow::Result<Option<OutboxPayload>> {
        Ok(self
            .conn
            .query_row(
                "SELECT raw, sent_copy FROM outbox WHERE id = ?1",
                params![id],
                |row| {
                    let raw: Vec<u8> = row.get(0)?;
                    let sent_copy: Option<Vec<u8>> = row.get(1)?;
                    Ok(OutboxPayload {
                        sent_copy: sent_copy.unwrap_or_else(|| raw.clone()),
                        raw,
                    })
                },
            )
            .optional()?)
    }

    /// How many messages are in the Outbox.
    pub fn outbox_count(&self) -> anyhow::Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    /// Marks waiting message `id` as being sent, counting the try. False when it
    /// is not waiting (another try has it, or it was edited or deleted).
    pub fn outbox_claim(&self, id: i64) -> anyhow::Result<bool> {
        let changed = self.conn.execute(
            "UPDATE outbox SET state = 'sending', attempts = attempts + 1
             WHERE id = ?1 AND state = 'waiting'",
            params![id],
        )?;
        Ok(changed == 1)
    }

    /// SMTP accepted message `id`: it waits only for its Sent copy to be recorded.
    pub fn outbox_mark_sent(&self, id: i64) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'sent', failure = NULL, last_error = NULL WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// A try at message `id` failed with `error`: decides, from `failure` and the
    /// tries so far, whether it waits for a retry, for the account, or has failed.
    /// Returns the state it is left in.
    pub fn outbox_record_failure(
        &self,
        id: i64,
        failure: SendFailure,
        error: &str,
        now: i64,
    ) -> anyhow::Result<Option<OutboxState>> {
        let Some(entry) = self.outbox_entry(id)? else {
            return Ok(None);
        };
        let attempts = entry.attempts.max(1);
        let (state, next_try) = match failure {
            SendFailure::Unreachable => {
                (OutboxState::Waiting, Some(now + retry_delay_secs(attempts)))
            }
            SendFailure::Temporary if attempts < MAX_TEMPORARY_ATTEMPTS => {
                (OutboxState::Waiting, Some(now + retry_delay_secs(attempts)))
            }
            SendFailure::Account => (OutboxState::Held, None),
            SendFailure::Temporary | SendFailure::Rejected | SendFailure::Interrupted => {
                (OutboxState::Failed, None)
            }
        };
        self.conn.execute(
            "UPDATE outbox SET state = ?2, failure = ?3, last_error = ?4, next_try = ?5
             WHERE id = ?1",
            params![id, state.as_str(), failure.as_str(), error, next_try],
        )?;
        Ok(Some(state))
    }

    /// Takes message `id` out of the Outbox (sent, deleted, or back in the
    /// composer). False when it was not there.
    pub fn outbox_remove(&self, id: i64) -> anyhow::Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM outbox WHERE id = ?1", params![id])?
            == 1)
    }

    /// Send now: message `id` is due at once, its schedule and failures forgotten.
    /// False while it is being sent (or already went).
    pub fn outbox_send_now(&self, id: i64) -> anyhow::Result<bool> {
        let changed = self.conn.execute(
            "UPDATE outbox SET state = 'waiting', send_at = NULL, next_try = NULL,
                failure = NULL, last_error = NULL,
                attempts = CASE WHEN state IN ('failed', 'held') THEN 0 ELSE attempts END
             WHERE id = ?1 AND state NOT IN ('sending', 'sent')",
            params![id],
        )?;
        Ok(changed == 1)
    }

    /// The network came back (or the computer woke): messages waiting out a
    /// backoff are due at once. Returns how many.
    pub fn outbox_retry_now(&self) -> anyhow::Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET next_try = NULL WHERE state = 'waiting' AND next_try IS NOT NULL",
            [],
        )?)
    }

    /// `account_id` got through to its server again: what waited for it is due.
    pub fn outbox_release_held(&self, account_id: &str) -> anyhow::Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET state = 'waiting', next_try = NULL, attempts = 0
             WHERE state = 'held' AND account_id = ?1",
            params![account_id],
        )?)
    }

    /// An interrupted send turned out not to have gone out: it waits again.
    pub fn outbox_requeue(&self, id: i64) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'waiting', next_try = NULL
             WHERE id = ?1 AND state = 'sending'",
            params![id],
        )?;
        Ok(())
    }

    /// The earliest time a waiting message is due, if any is.
    pub fn outbox_next_due(&self) -> anyhow::Result<Option<i64>> {
        Ok(self
            .outbox_entries()?
            .iter()
            .filter_map(OutboxEntry::due_at)
            .min())
    }

    /// Whether the cached Sent folder has the message with this Message-ID (as
    /// stored: without angle brackets).
    pub fn has_sent_copy(&self, account_id: &str, message_id: &str) -> anyhow::Result<bool> {
        let Some(id) = crate::mime::normalize_msg_id(message_id) else {
            return Ok(false);
        };
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM messages WHERE account_id = ?1 AND message_id = ?2 AND folder = 'sent'
                 LIMIT 1",
                params![account_id, id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }
}

/// Builds `draft` for the Outbox as `cfg` sends it: a fresh Message-ID named after
/// the address it is from, the bytes SMTP gets (no Bcc header), the Sent copy
/// (with it), and the envelope. Reads the attached files.
pub fn build_message(
    cfg: &crate::AccountConfig,
    draft: &crate::SendDraft,
    keep: OutboxDraft,
    send_at: Option<i64>,
) -> anyhow::Result<NewOutboxMessage> {
    use crate::imap_smtp;
    let from_email = draft
        .identity
        .as_ref()
        .map_or(cfg.email.as_str(), |i| i.email.as_str());
    let message_id = imap_smtp::generate_message_id(from_email);
    let email = imap_smtp::build_outgoing_message(cfg, draft, &message_id)?;
    let envelope = imap_smtp::smtp_envelope(cfg, &email)?;
    let raw = imap_smtp::wire_copy(&email).formatted();
    let with_bcc = email.formatted();
    Ok(NewOutboxMessage {
        account_id: cfg.id.clone(),
        message_id,
        sent_copy: (with_bcc != raw).then_some(with_bcc),
        raw,
        envelope_from: envelope
            .from()
            .map(ToString::to_string)
            .unwrap_or_else(|| cfg.email.clone()),
        recipients: envelope.to().iter().map(ToString::to_string).collect(),
        draft: keep,
        send_at,
    })
}

/// `raw` with its Date header set to `epoch` (Unix seconds, written in UTC), so a
/// message sent from the Outbox is dated when it left, not when it was written.
/// A message without a Date header gets one.
pub fn restamp_date(raw: &[u8], epoch: i64) -> Vec<u8> {
    let Ok(stamp) = jiff::Timestamp::from_second(epoch)
        .map(|t| t.to_zoned(jiff::tz::TimeZone::UTC))
        .and_then(|z| jiff::fmt::rfc2822::to_string(&z))
    else {
        return raw.to_vec();
    };
    let header_end = find(raw, b"\r\n\r\n")
        .or_else(|| find(raw, b"\n\n"))
        .unwrap_or(raw.len());
    // Header lines: start offsets of each line in the header block.
    let mut line_start = 0usize;
    let mut found: Option<(usize, usize)> = None;
    while line_start < header_end {
        let line_end = raw[line_start..header_end]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(header_end, |p| line_start + p + 1);
        let line = &raw[line_start..line_end];
        if let Some((start, _)) = found {
            if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
                found = Some((start, line_end));
            } else {
                break;
            }
        } else if line.len() >= 5 && line[..5].eq_ignore_ascii_case(b"date:") {
            found = Some((line_start, line_end));
        }
        line_start = line_end;
    }
    let newline: &[u8] = if find(raw, b"\r\n").is_some() {
        b"\r\n"
    } else {
        b"\n"
    };
    let mut header = b"Date: ".to_vec();
    header.extend_from_slice(stamp.as_bytes());
    header.extend_from_slice(newline);
    let mut out = Vec::with_capacity(raw.len() + 8);
    match found {
        Some((start, end)) => {
            out.extend_from_slice(&raw[..start]);
            out.extend_from_slice(&header);
            // A Date header that ran to the end of the header block keeps the
            // block's line break.
            let end = end.min(header_end);
            if end == header_end && !raw[start..end].ends_with(b"\n") {
                out.truncate(out.len() - newline.len());
            }
            out.extend_from_slice(&raw[end..]);
        }
        None => {
            out.extend_from_slice(&header);
            out.extend_from_slice(raw);
        }
    }
    out
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDb(PathBuf);

    impl TempDb {
        fn new(tag: &str) -> (Self, MailDb) {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "filamentmail-outbox-{tag}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let db = MailDb::open(&dir.join("mail.db")).unwrap();
            (Self(dir), db)
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn message(send_at: Option<i64>) -> NewOutboxMessage {
        NewOutboxMessage {
            account_id: "acc".into(),
            message_id: "abc.123@example.com".into(),
            raw: b"Date: Thu, 3 Dec 2026 10:00:00 +0000\r\nSubject: Hi\r\n\r\nHello\r\n".to_vec(),
            sent_copy: Some(
                b"Date: Thu, 3 Dec 2026 10:00:00 +0000\r\nBcc: hidden@example.com\r\nSubject: Hi\r\n\r\nHello\r\n"
                    .to_vec(),
            ),
            envelope_from: "me@example.com".into(),
            recipients: vec!["you@example.com".into(), "hidden@example.com".into()],
            draft: OutboxDraft {
                to: "you@example.com".into(),
                bcc: "hidden@example.com".into(),
                subject: "Hi".into(),
                body: "Hello".into(),
                kind: "new".into(),
                ..Default::default()
            },
            send_at,
        }
    }

    /// A fake SMTP server's answer to one try.
    fn attempt(db: &MailDb, id: i64, now: i64, answer: Result<(), &str>) -> Option<OutboxState> {
        assert!(db.outbox_claim(id).unwrap(), "claimed while waiting");
        assert_eq!(
            db.outbox_entry(id).unwrap().unwrap().state,
            OutboxState::Sending
        );
        match answer {
            Ok(()) => {
                db.outbox_mark_sent(id).unwrap();
                Some(OutboxState::Sent)
            }
            Err(text) => db
                .outbox_record_failure(id, classify_send_error(text, false), text, now)
                .unwrap(),
        }
    }

    #[test]
    fn a_message_waits_then_goes_out_and_is_removed() {
        let (_tmp, db) = TempDb::new("happy");
        let id = db.outbox_add(&message(None), 1000).unwrap();
        let entry = db.outbox_entry(id).unwrap().unwrap();
        assert_eq!(entry.state, OutboxState::Waiting);
        assert!(entry.is_due(1000));
        assert_eq!(entry.recipients, ["you@example.com", "hidden@example.com"]);
        assert_eq!(entry.draft.bcc, "hidden@example.com");
        let payload = db.outbox_payload(id).unwrap().unwrap();
        assert!(
            !String::from_utf8_lossy(&payload.raw).contains("Bcc"),
            "SMTP never sees Bcc"
        );
        assert!(String::from_utf8_lossy(&payload.sent_copy).contains("Bcc: hidden@"));

        assert_eq!(attempt(&db, id, 1000, Ok(())), Some(OutboxState::Sent));
        assert!(
            !db.outbox_claim(id).unwrap(),
            "a sent message is not sent twice"
        );
        assert!(db.outbox_remove(id).unwrap());
        assert_eq!(db.outbox_count().unwrap(), 0);
    }

    #[test]
    fn an_unreachable_server_is_retried_with_backoff_forever() {
        let (_tmp, db) = TempDb::new("offline");
        let id = db.outbox_add(&message(None), 0).unwrap();
        let mut now = 0;
        let mut waits = Vec::new();
        for _ in 0..12 {
            let state = attempt(
                &db,
                id,
                now,
                Err("network error: Connection refused (os error 111)"),
            );
            assert_eq!(state, Some(OutboxState::Waiting));
            let entry = db.outbox_entry(id).unwrap().unwrap();
            assert_eq!(entry.failure, Some(SendFailure::Unreachable));
            let due = entry.due_at().unwrap();
            assert!(!entry.is_due(due - 1));
            waits.push(due - now);
            now = due;
        }
        assert_eq!(&waits[..7], &[30, 60, 120, 240, 480, 960, 1800]);
        assert!(
            waits[7..].iter().all(|&w| w == 1800),
            "capped at half an hour: {waits:?}"
        );

        // The network comes back: due at once.
        attempt(&db, id, now, Err("failed to lookup address information"));
        assert!(!db.outbox_entry(id).unwrap().unwrap().is_due(now));
        assert_eq!(db.outbox_retry_now().unwrap(), 1);
        assert!(db.outbox_entry(id).unwrap().unwrap().is_due(now));
        assert_eq!(attempt(&db, id, now, Ok(())), Some(OutboxState::Sent));
    }

    #[test]
    fn a_refused_sign_in_holds_mail_until_the_account_works() {
        let (_tmp, db) = TempDb::new("auth");
        let id = db.outbox_add(&message(None), 0).unwrap();
        let state = attempt(
            &db,
            id,
            10,
            Err("sending message over SMTP: permanent error (535): 5.7.8 Authentication failed"),
        );
        assert_eq!(state, Some(OutboxState::Held));
        let entry = db.outbox_entry(id).unwrap().unwrap();
        assert_eq!(entry.failure, Some(SendFailure::Account));
        assert_eq!(entry.due_at(), None, "not retried on its own");
        assert_eq!(
            db.outbox_retry_now().unwrap(),
            0,
            "the network coming back is not enough"
        );
        assert_eq!(db.outbox_release_held("other").unwrap(), 0);
        assert_eq!(db.outbox_release_held("acc").unwrap(), 1);
        assert!(db.outbox_entry(id).unwrap().unwrap().is_due(10));
        // A certificate problem waits too.
        let state = attempt(
            &db,
            id,
            20,
            Err("tls error: invalid peer certificate: UnknownIssuer"),
        );
        assert_eq!(state, Some(OutboxState::Held));
    }

    #[test]
    fn a_permanent_rejection_fails_and_shows_why() {
        let (_tmp, db) = TempDb::new("rejected");
        let id = db.outbox_add(&message(None), 0).unwrap();
        let text = "sending message over SMTP: permanent error (550): 5.1.1 <you@example.com>: Recipient address rejected";
        assert_eq!(attempt(&db, id, 5, Err(text)), Some(OutboxState::Failed));
        let entry = db.outbox_entry(id).unwrap().unwrap();
        assert_eq!(entry.failure, Some(SendFailure::Rejected));
        assert_eq!(entry.last_error.as_deref(), Some(text));
        assert_eq!(entry.due_at(), None);
        assert!(!db.outbox_claim(id).unwrap());
        // Send now tries again from scratch.
        assert!(db.outbox_send_now(id).unwrap());
        let entry = db.outbox_entry(id).unwrap().unwrap();
        assert_eq!((entry.state, entry.attempts), (OutboxState::Waiting, 0));
        assert_eq!((entry.failure, entry.last_error.as_deref()), (None, None));
        assert!(entry.is_due(5));
    }

    #[test]
    fn temporary_failures_give_up_after_a_few_tries() {
        let (_tmp, db) = TempDb::new("temporary");
        let id = db.outbox_add(&message(None), 0).unwrap();
        let mut now = 0;
        for n in 1..MAX_TEMPORARY_ATTEMPTS {
            let state = attempt(
                &db,
                id,
                now,
                Err("sending message over SMTP: transient error (451): try later"),
            );
            assert_eq!(state, Some(OutboxState::Waiting), "try {n}");
            now = db.outbox_entry(id).unwrap().unwrap().due_at().unwrap();
        }
        let state = attempt(
            &db,
            id,
            now,
            Err("sending message over SMTP: transient error (451): try later"),
        );
        assert_eq!(state, Some(OutboxState::Failed));
    }

    #[test]
    fn scheduled_mail_waits_for_its_time_and_send_now_skips_it() {
        let (_tmp, db) = TempDb::new("scheduled");
        let id = db.outbox_add(&message(Some(5000)), 1000).unwrap();
        let entry = db.outbox_entry(id).unwrap().unwrap();
        assert!(entry.is_scheduled(1000));
        assert!(!entry.is_due(4999));
        assert!(entry.is_due(5000));
        assert_eq!(db.outbox_next_due().unwrap(), Some(5000));
        // Overdue after the app was closed: due as soon as it starts.
        assert!(entry.is_due(90_000));
        assert!(db.outbox_send_now(id).unwrap());
        assert!(db.outbox_entry(id).unwrap().unwrap().is_due(1000));
        // A scheduled one comes before an older plain one in the list.
        let later = db.outbox_add(&message(Some(3000)), 2000).unwrap();
        let order: Vec<i64> = db.outbox_entries().unwrap().iter().map(|e| e.id).collect();
        assert_eq!(order, [id, later]);
    }

    #[test]
    fn interrupted_sends_are_checked_before_sending_again() {
        let (_tmp, mut db) = TempDb::new("interrupted");
        let id = db.outbox_add(&message(None), 0).unwrap();
        assert!(db.outbox_claim(id).unwrap());
        // The app stops here; on the next start the row is still `sending`.
        let entry = db.outbox_entries().unwrap().remove(0);
        assert_eq!(entry.state, OutboxState::Sending);
        assert!(!db.has_sent_copy("acc", &entry.message_id).unwrap());

        assert_eq!(
            interrupted_verdict(false, true, Some(Ok(false))),
            Interrupted::SendAgain
        );
        assert_eq!(
            interrupted_verdict(false, true, Some(Ok(true))),
            Interrupted::AlreadySent
        );
        assert_eq!(
            interrupted_verdict(false, true, Some(Err(()))),
            Interrupted::CheckLater
        );
        assert_eq!(
            interrupted_verdict(false, false, None),
            Interrupted::AskUser
        );
        assert_eq!(
            interrupted_verdict(true, false, None),
            Interrupted::AlreadySent
        );

        // Not on the server: it waits to be sent again.
        db.outbox_requeue(id).unwrap();
        assert!(db.outbox_entry(id).unwrap().unwrap().is_due(0));

        // With the Sent copy cached, it went out.
        assert!(db.outbox_claim(id).unwrap());
        db.record_local_sent(
            "acc",
            crate::Address::new("Me", "me@example.com"),
            Vec::new(),
            "Hi",
            "Hello",
            None,
            Some("<abc.123@example.com>"),
        )
        .unwrap();
        assert!(db.has_sent_copy("acc", "<abc.123@example.com>").unwrap());
        assert!(!db.has_sent_copy("other", "abc.123@example.com").unwrap());

        // Nothing can tell: the person decides, told why.
        db.outbox_record_failure(id, SendFailure::Interrupted, INTERRUPTED_TEXT, 0)
            .unwrap();
        let entry = db.outbox_entry(id).unwrap().unwrap();
        assert_eq!(entry.state, OutboxState::Failed);
        assert_eq!(entry.failure, Some(SendFailure::Interrupted));
    }

    #[test]
    fn errors_are_sorted_by_what_happens_next() {
        let c = |t: &str| classify_send_error(t, false);
        assert_eq!(
            c("network error: Connection refused (os error 111)"),
            SendFailure::Unreachable
        );
        assert_eq!(c("Connection error: timed out"), SendFailure::Unreachable);
        assert_eq!(
            c("failed to lookup address information: Name or service not known"),
            SendFailure::Unreachable
        );
        assert_eq!(
            c("sending message over SMTP: permanent error (550): 5.1.1 no such user"),
            SendFailure::Rejected
        );
        assert_eq!(
            c("sending message over SMTP: permanent error (552): message too big"),
            SendFailure::Rejected
        );
        assert_eq!(
            c("sending message over SMTP: permanent error (535): 5.7.8 Authentication failed"),
            SendFailure::Account
        );
        assert_eq!(
            c(
                "sending message over SMTP: permanent error (534): 5.7.9 Application-specific password required"
            ),
            SendFailure::Account
        );
        assert_eq!(c("Password missing in keyring"), SendFailure::Account);
        assert_eq!(c("certificate verify failed"), SendFailure::Account);
        assert_eq!(
            c("sending message over SMTP: transient error (421): service not available"),
            SendFailure::Temporary
        );
        assert_eq!(c("something odd"), SendFailure::Temporary);
        assert_eq!(
            classify_send_error("OAuth2 sign-in required", true),
            SendFailure::Account
        );
    }

    #[test]
    fn restamping_replaces_the_date_and_nothing_else() {
        let raw = b"From: a@x\r\nDate: Mon, 1 Jan 2024 00:00:00\r\n +0000\r\nSubject: Hi\r\n\r\nDate: in the body\r\n";
        let out = String::from_utf8(restamp_date(raw, 1_796_284_800)).unwrap();
        assert_eq!(
            out,
            "From: a@x\r\nDate: Thu, 3 Dec 2026 08:00:00 +0000\r\nSubject: Hi\r\n\r\nDate: in the body\r\n"
        );
        let no_date = b"Subject: Hi\r\n\r\nBody";
        let out = String::from_utf8(restamp_date(no_date, 1_796_284_800)).unwrap();
        assert!(out.starts_with("Date: Thu, 3 Dec 2026 08:00:00 +0000\r\nSubject: Hi\r\n\r\n"));
        // The last header line.
        let last = b"Subject: Hi\r\nDate: Mon, 1 Jan 2024 00:00:00 +0000\r\n\r\nBody";
        let out = String::from_utf8(restamp_date(last, 1_796_284_800)).unwrap();
        assert_eq!(
            out,
            "Subject: Hi\r\nDate: Thu, 3 Dec 2026 08:00:00 +0000\r\n\r\nBody"
        );
    }

    #[test]
    fn a_built_message_keeps_bcc_out_of_what_smtp_gets() {
        let cfg = crate::AccountConfig::imap_preset("acc", "me@example.com");
        let draft = crate::SendDraft {
            account_id: "acc".into(),
            to: vec!["you@example.com".into()],
            cc: Vec::new(),
            bcc: vec!["hidden@example.com".into()],
            subject: "Hi".into(),
            body_text: "Hello".into(),
            body_html: None,
            attachments: Vec::new(),
            in_reply_to: None,
            references: Vec::new(),
            identity: None,
            calendar: None,
        };
        let built = build_message(&cfg, &draft, OutboxDraft::default(), Some(42)).unwrap();
        let wire = String::from_utf8_lossy(&built.raw).to_string();
        assert!(!wire.contains("hidden@example.com"), "{wire}");
        assert!(wire.contains(&format!("<{}>", built.message_id)));
        let copy = String::from_utf8_lossy(built.sent_copy.as_deref().unwrap()).to_string();
        assert!(copy.contains("Bcc: hidden@example.com"), "{copy}");
        assert_eq!(built.envelope_from, "me@example.com");
        assert_eq!(built.recipients, ["you@example.com", "hidden@example.com"]);
        assert_eq!(built.send_at, Some(42));
        assert!(built.message_id.ends_with("@example.com"));
    }
}
