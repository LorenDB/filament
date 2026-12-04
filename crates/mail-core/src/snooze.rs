//! Snoozed conversations.
//!
//! Snooze is kept on this computer: the conversation stays in the server's
//! INBOX, and only this cache remembers to hide it until its time. A row names the
//! conversation (`account::thread key`, which re-downloading the same messages
//! gives again, and which follows a conversation when threads merge) and the
//! messages it had when snoozed, by Message-ID, so a sync can tell new mail from
//! old. The conversation comes back to the Inbox when its time comes, when new
//! mail arrives in it, or when the person unsnoozes it; it is forgotten when it
//! leaves the Inbox (archived, deleted or moved, here or elsewhere).
//!
//! A woken row stays a while with the time it woke, so the conversation sorts at
//! the top of the Inbox by that time until newer mail passes it.

use crate::model::{FolderRole, Message, Thread};
use crate::storage::MailDb;
use rusqlite::{Transaction, params};
use std::collections::HashSet;

/// One snoozed (or just woken) conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnoozeEntry {
    pub thread_id: String,
    pub account_id: String,
    /// When it comes back (Unix seconds).
    pub wake_at: i64,
    pub snoozed_at: i64,
    /// The messages it had when snoozed (see [`message_key`]).
    pub known: Vec<String>,
    pub subject: String,
    /// When it came back; `None` while it is snoozed.
    pub woke_at: Option<i64>,
}

impl SnoozeEntry {
    pub fn is_snoozed(&self) -> bool {
        self.woke_at.is_none()
    }
}

/// What a review found for one conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnoozeChange {
    /// Its time came: back to the top of the Inbox, unread.
    Wake(String),
    /// New mail arrived in it: back in the Inbox with that mail.
    NewMail(String),
    /// It left the Inbox (or the cache): the snooze is forgotten.
    Left(String),
    /// It woke earlier and newer mail has passed it: the row is no longer needed.
    Settled(String),
}

impl SnoozeChange {
    pub fn thread_id(&self) -> &str {
        match self {
            Self::Wake(id) | Self::NewMail(id) | Self::Left(id) | Self::Settled(id) => id,
        }
    }
}

/// How a message is remembered: its Message-ID, or the cache's row id for one
/// without.
pub fn message_key(message: &Message) -> String {
    message
        .message_id
        .as_deref()
        .and_then(crate::mime::normalize_msg_id)
        .unwrap_or_else(|| format!("row:{}", message.id))
}

/// Looks at every snoozed and woken conversation against the cache's `threads`
/// at `now`.
pub fn review(entries: &[SnoozeEntry], threads: &[Thread], now: i64) -> Vec<SnoozeChange> {
    let mut changes = Vec::new();
    for entry in entries {
        let id = entry.thread_id.clone();
        let Some(thread) = threads.iter().find(|t| t.id == entry.thread_id) else {
            // None of its account's mail is loaded (a cache that couldn't be read,
            // or one being downloaded again): that says nothing about this one.
            if threads.iter().any(|t| t.account_id == entry.account_id) {
                changes.push(SnoozeChange::Left(id));
            }
            continue;
        };
        if !thread.in_folder(FolderRole::Inbox) {
            changes.push(SnoozeChange::Left(id));
            continue;
        }
        if let Some(woke_at) = entry.woke_at {
            let latest = thread
                .messages
                .iter()
                .map(|m| m.sort_epoch)
                .max()
                .unwrap_or(0);
            if latest >= woke_at {
                changes.push(SnoozeChange::Settled(id));
            }
            continue;
        }
        let known: HashSet<&str> = entry.known.iter().map(String::as_str).collect();
        let arrived = thread
            .messages
            .iter()
            .any(|m| m.in_role(FolderRole::Inbox) && !known.contains(message_key(m).as_str()));
        if arrived {
            changes.push(SnoozeChange::NewMail(id));
        } else if entry.wake_at <= now {
            changes.push(SnoozeChange::Wake(id));
        }
    }
    changes
}

/// Creates the `snoozed` table (part of schema version 10).
pub(crate) fn create_table(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS snoozed (
            thread_id TEXT PRIMARY KEY,
            account_id TEXT NOT NULL,
            wake_at INTEGER NOT NULL,
            snoozed_at INTEGER NOT NULL,
            known_json TEXT NOT NULL,
            subject TEXT NOT NULL DEFAULT '',
            woke_at INTEGER
         );",
    )?;
    Ok(())
}

impl crate::model::MailStore {
    /// Marks the conversations whose time came (`SnoozeChange::Wake`) unread, as
    /// Mark unread does. Returns those that changed, with their flag, for the
    /// server.
    pub fn wake_snoozed(&mut self, changes: &[SnoozeChange]) -> Vec<(String, bool)> {
        let mut changed = Vec::new();
        for change in changes {
            let SnoozeChange::Wake(id) = change else {
                continue;
            };
            let Some(thread) = self.threads.iter().find(|t| t.id == *id) else {
                continue;
            };
            let flagged = thread.flagged;
            if !thread.unread && self.set_thread_flags(id, true, flagged) {
                changed.push((id.clone(), flagged));
            }
        }
        changed
    }
}

/// Moves a snooze along when two conversations merge into `to`.
pub(crate) fn rekey(tx: &Transaction<'_>, from: &str, to: &str) -> anyhow::Result<()> {
    tx.execute(
        "UPDATE OR IGNORE snoozed SET thread_id = ?2 WHERE thread_id = ?1",
        params![from, to],
    )?;
    // `to` was snoozed too: its own row stands.
    tx.execute("DELETE FROM snoozed WHERE thread_id = ?1", params![from])?;
    Ok(())
}

impl MailDb {
    /// Snoozes `thread` until `wake_at`, remembering the messages it has now.
    /// Snoozing it again moves its time.
    pub fn snooze(&self, thread: &Thread, wake_at: i64, now: i64) -> anyhow::Result<()> {
        let known: Vec<String> = thread.messages.iter().map(message_key).collect();
        self.conn.execute(
            "INSERT OR REPLACE INTO snoozed
                (thread_id, account_id, wake_at, snoozed_at, known_json, subject, woke_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![
                thread.id,
                thread.account_id,
                wake_at,
                now,
                serde_json::to_string(&known)?,
                thread.subject,
            ],
        )?;
        Ok(())
    }

    /// Forgets `thread_id`'s snooze (unsnoozed, or it left the Inbox). False when
    /// it had none.
    pub fn unsnooze(&self, thread_id: &str) -> anyhow::Result<bool> {
        Ok(self.conn.execute(
            "DELETE FROM snoozed WHERE thread_id = ?1",
            params![thread_id],
        )? == 1)
    }

    /// Every snoozed and woken conversation, the soonest to wake first.
    pub fn snoozes(&self) -> anyhow::Result<Vec<SnoozeEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT thread_id, account_id, wake_at, snoozed_at, known_json, subject, woke_at
             FROM snoozed ORDER BY wake_at, thread_id",
        )?;
        let rows = stmt.query_map([], |row| {
            let known: String = row.get(4)?;
            Ok(SnoozeEntry {
                thread_id: row.get(0)?,
                account_id: row.get(1)?,
                wake_at: row.get(2)?,
                snoozed_at: row.get(3)?,
                known: serde_json::from_str(&known).unwrap_or_default(),
                subject: row.get(5)?,
                woke_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Records what a [`review`] found: woken conversations keep their row with
    /// the time they woke; the rest are forgotten.
    pub fn apply_snooze_changes(&self, changes: &[SnoozeChange], now: i64) -> anyhow::Result<()> {
        for change in changes {
            match change {
                SnoozeChange::Wake(id) => {
                    self.conn.execute(
                        "UPDATE snoozed SET woke_at = ?2 WHERE thread_id = ?1",
                        params![id, now],
                    )?;
                }
                SnoozeChange::NewMail(id) | SnoozeChange::Left(id) | SnoozeChange::Settled(id) => {
                    self.unsnooze(id)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock;
    use crate::model::FilterMode;

    fn inbox_thread(store: &crate::MailStore) -> Thread {
        store
            .threads
            .iter()
            .find(|t| t.in_folder(FolderRole::Inbox))
            .cloned()
            .expect("the sample inbox has mail")
    }

    fn entry(thread: &Thread, wake_at: i64) -> SnoozeEntry {
        SnoozeEntry {
            thread_id: thread.id.clone(),
            account_id: thread.account_id.clone(),
            wake_at,
            snoozed_at: 0,
            known: thread.messages.iter().map(message_key).collect(),
            subject: thread.subject.clone(),
            woke_at: None,
        }
    }

    #[test]
    fn a_snoozed_conversation_wakes_at_its_time() {
        let store = mock::seed_store();
        let thread = inbox_thread(&store);
        let entries = [entry(&thread, 1000)];
        assert!(review(&entries, &store.threads, 999).is_empty());
        assert_eq!(
            review(&entries, &store.threads, 1000),
            [SnoozeChange::Wake(thread.id.clone())]
        );
    }

    #[test]
    fn waking_marks_a_read_conversation_unread() {
        let mut store = mock::seed_store();
        let thread = inbox_thread(&store);
        let id = thread.id.clone();
        store.set_thread_flags(&id, false, true);
        let wake = [SnoozeChange::Wake(id.clone())];
        assert_eq!(store.wake_snoozed(&wake), [(id.clone(), true)]);
        let woken = store.threads.iter().find(|t| t.id == id).unwrap();
        assert!(woken.unread && woken.flagged);
        assert!(woken.messages.iter().all(|m| m.unread));
        // Already unread: nothing to tell the server.
        assert!(store.wake_snoozed(&wake).is_empty());
        // Only waking does it.
        store.set_thread_flags(&id, false, false);
        assert!(
            store
                .wake_snoozed(&[SnoozeChange::NewMail(id.clone())])
                .is_empty()
        );
        assert!(!store.threads.iter().find(|t| t.id == id).unwrap().unread);
    }

    #[test]
    fn new_mail_in_a_snoozed_conversation_brings_it_back() {
        let mut store = mock::seed_store();
        let thread = inbox_thread(&store);
        let entries = [entry(&thread, i64::MAX)];
        let slot = store
            .threads
            .iter_mut()
            .find(|t| t.id == thread.id)
            .unwrap();
        let mut reply = slot.messages[0].clone();
        reply.id = "new-row".into();
        reply.message_id = Some("<brand.new@example.com>".into());
        reply.folder = FolderRole::Inbox;
        reply.copies.clear();
        slot.messages.push(reply.clone());
        assert_eq!(
            review(&entries, &store.threads, 0),
            [SnoozeChange::NewMail(thread.id.clone())]
        );
        // My own reply, filed in Sent, is not new mail.
        let slot = store
            .threads
            .iter_mut()
            .find(|t| t.id == thread.id)
            .unwrap();
        slot.messages.last_mut().unwrap().folder = FolderRole::Sent;
        assert!(review(&entries, &store.threads, 0).is_empty());
    }

    #[test]
    fn leaving_the_inbox_forgets_the_snooze() {
        let mut store = mock::seed_store();
        let thread = inbox_thread(&store);
        let entries = [entry(&thread, i64::MAX)];
        let slot = store
            .threads
            .iter_mut()
            .find(|t| t.id == thread.id)
            .unwrap();
        for m in &mut slot.messages {
            m.folder = FolderRole::Archive;
            m.copies.clear();
        }
        assert_eq!(
            review(&entries, &store.threads, 0),
            [SnoozeChange::Left(thread.id.clone())]
        );
        // Gone from the cache while the rest of its account's mail is there.
        store.threads.retain(|t| t.id != thread.id);
        assert_eq!(
            review(&entries, &store.threads, 0),
            [SnoozeChange::Left(thread.id.clone())]
        );
        // None of its account's mail loaded: kept for when it is.
        assert!(review(&entries, &[], 0).is_empty());
    }

    #[test]
    fn a_woken_conversation_stays_on_top_until_newer_mail_passes_it() {
        let store = mock::seed_store();
        let thread = inbox_thread(&store);
        let latest = thread.messages.iter().map(|m| m.sort_epoch).max().unwrap();
        let mut woken = entry(&thread, 0);
        woken.woke_at = Some(latest + 10);
        assert!(review(&[woken.clone()], &store.threads, latest + 20).is_empty());
        woken.woke_at = Some(latest);
        assert_eq!(
            review(&[woken], &store.threads, latest + 20),
            [SnoozeChange::Settled(thread.id.clone())]
        );
    }

    #[test]
    fn a_snoozed_conversation_shows_in_snoozed_and_leaves_inbox_counts() {
        let mut store = mock::seed_store();
        let mut thread = inbox_thread(&store);
        let slot = store
            .threads
            .iter_mut()
            .find(|t| t.id == thread.id)
            .unwrap();
        slot.messages.iter_mut().for_each(|m| m.unread = true);
        slot.refresh_state();
        thread = slot.clone();
        let inbox_before = store.filtered_threads(None, FolderRole::Inbox, FilterMode::All, "");
        let unread_before = store.unread_count(None, FolderRole::Inbox);
        let account_before = store.account_unread_count(&thread.account_id);

        store.set_snoozes(&[entry(&thread, 9000)]);
        let inbox = store.filtered_threads(None, FolderRole::Inbox, FilterMode::All, "");
        assert_eq!(inbox.len(), inbox_before.len() - 1);
        assert!(inbox.iter().all(|&i| store.threads[i].id != thread.id));
        let snoozed = store.filtered_threads(None, FolderRole::Snoozed, FilterMode::All, "");
        assert_eq!(snoozed.len(), 1);
        assert_eq!(store.threads[snoozed[0]].id, thread.id);
        assert_eq!(
            store.unread_count(None, FolderRole::Inbox),
            unread_before - 1
        );
        assert_eq!(
            store.account_unread_count(&thread.account_id),
            account_before - 1
        );

        // Woken: back in the Inbox, at the top.
        let mut woken = entry(&thread, 9000);
        woken.woke_at = Some(i64::MAX / 2);
        store.set_snoozes(&[woken]);
        let inbox = store.filtered_threads(None, FolderRole::Inbox, FilterMode::All, "");
        assert_eq!(store.threads[inbox[0]].id, thread.id);
        assert!(
            store
                .filtered_threads(None, FolderRole::Snoozed, FilterMode::All, "")
                .is_empty()
        );
    }

    #[test]
    fn snoozes_survive_a_restart_and_wake_once() {
        let dir = std::env::temp_dir().join(format!(
            "filamentmail-snooze-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mail.db");
        let store = mock::seed_store();
        let thread = inbox_thread(&store);
        {
            let db = MailDb::open(&path).unwrap();
            db.snooze(&thread, 5000, 100).unwrap();
            // Snoozing again moves the time.
            db.snooze(&thread, 6000, 200).unwrap();
        }
        let db = MailDb::open(&path).unwrap();
        let entries = db.snoozes().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].wake_at, entries[0].snoozed_at), (6000, 200));
        assert!(entries[0].is_snoozed());
        assert_eq!(entries[0].known.len(), thread.messages.len());

        let changes = review(&entries, &store.threads, 6000);
        assert_eq!(changes, [SnoozeChange::Wake(thread.id.clone())]);
        db.apply_snooze_changes(&changes, 6000).unwrap();
        let entries = db.snoozes().unwrap();
        assert_eq!(entries[0].woke_at, Some(6000));
        // Woken once: a later review doesn't wake it again.
        assert!(
            review(&entries, &store.threads, 7000)
                .iter()
                .all(|c| !matches!(c, SnoozeChange::Wake(_)))
        );
        assert!(db.unsnooze(&thread.id).unwrap());
        assert!(db.snoozes().unwrap().is_empty());
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
