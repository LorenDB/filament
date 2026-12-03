//! Per-mailbox IMAP sync state (UIDVALIDITY, HIGHESTMODSEQ) and the
//! per-message storage helpers used to reconcile local rows with the server:
//! flag updates, deletions, purges and post-MOVE relocation.

use crate::storage::MailDb;
use rusqlite::{OptionalExtension, Transaction, params};

/// What we remember about a server mailbox between syncs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MailboxSyncState {
    pub uid_validity: Option<u32>,
    /// HIGHESTMODSEQ seen after the last successful flag reconciliation
    /// (CONDSTORE servers only).
    pub highest_modseq: Option<u64>,
}

/// Result of comparing the server's UIDVALIDITY with the stored one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UidValidityCheck {
    /// Same value as last time: local UIDs are still meaningful.
    Unchanged,
    /// No value stored yet; it has now been recorded.
    FirstSeen,
    /// The value changed: every local row for the mailbox was purged
    /// (count given) and the mailbox must be resynced from scratch.
    Changed { purged: usize },
}

/// Server-side flag state for one message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerFlags {
    pub uid: u32,
    pub unread: bool,
    pub flagged: bool,
}

/// Row id used for server-backed messages. Mirrors `mime::parse_rfc822`,
/// which derives `id` from the same three parts.
pub(crate) fn message_row_id(account_id: &str, mailbox: &str, uid: u32) -> String {
    format!("{account_id}:{mailbox}:{uid}")
}

/// Deletes the rows (plus FTS, attachment parts and threading refs) for the given message ids.
pub(crate) fn delete_rows_by_id(tx: &Transaction<'_>, ids: &[String]) -> anyhow::Result<usize> {
    let mut removed = 0usize;
    for id in ids {
        tx.execute("DELETE FROM messages_fts WHERE msg_id = ?1", params![id])?;
        tx.execute("DELETE FROM attachment_parts WHERE message_id = ?1", params![id])?;
        tx.execute("DELETE FROM message_refs WHERE row_id = ?1", params![id])?;
        removed += tx.execute("DELETE FROM messages WHERE id = ?1", params![id])?;
    }
    Ok(removed)
}

fn row_id_for_uid(
    tx: &Transaction<'_>,
    account_id: &str,
    mailbox: &str,
    uid: u32,
) -> anyhow::Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT id FROM messages
             WHERE account_id = ?1 AND imap_mailbox = ?2 AND imap_uid = ?3",
            params![account_id, mailbox, uid as i64],
            |row| row.get(0),
        )
        .optional()?)
}

impl MailDb {
    /// Creates the sync-state table. Idempotent; called from `MailDb::open`.
    pub(crate) fn init_sync_state_schema(&self) -> anyhow::Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS mailbox_sync_state (
                account_id TEXT NOT NULL,
                mailbox TEXT NOT NULL,
                uid_validity INTEGER,
                highest_modseq INTEGER,
                PRIMARY KEY(account_id, mailbox)
            );",
        )?;
        Ok(())
    }

    pub fn mailbox_sync_state(
        &self,
        account_id: &str,
        mailbox: &str,
    ) -> anyhow::Result<MailboxSyncState> {
        let row: Option<(Option<i64>, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT uid_validity, highest_modseq FROM mailbox_sync_state
                 WHERE account_id = ?1 AND mailbox = ?2",
                params![account_id, mailbox],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(match row {
            Some((v, m)) => MailboxSyncState {
                uid_validity: v.and_then(|v| u32::try_from(v).ok()),
                highest_modseq: m.and_then(|m| u64::try_from(m).ok()),
            },
            None => MailboxSyncState::default(),
        })
    }

    /// Records the HIGHESTMODSEQ reached by the last flag reconciliation
    /// (`None` forgets it, forcing a full FLAGS fetch next time).
    pub fn set_mailbox_highest_modseq(
        &self,
        account_id: &str,
        mailbox: &str,
        modseq: Option<u64>,
    ) -> anyhow::Result<()> {
        let modseq = modseq.and_then(|m| i64::try_from(m).ok());
        self.conn.execute(
            "INSERT INTO mailbox_sync_state (account_id, mailbox, highest_modseq)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(account_id, mailbox) DO UPDATE SET highest_modseq = excluded.highest_modseq",
            params![account_id, mailbox, modseq],
        )?;
        Ok(())
    }

    /// Compares the server's UIDVALIDITY for `mailbox` with the stored value.
    /// On a change, purges every local row of that mailbox and resets its
    /// stored state so the caller resyncs it from scratch.
    pub fn check_uid_validity(
        &mut self,
        account_id: &str,
        mailbox: &str,
        server_uid_validity: u32,
    ) -> anyhow::Result<UidValidityCheck> {
        let stored = self.mailbox_sync_state(account_id, mailbox)?.uid_validity;
        let outcome = match stored {
            Some(v) if v == server_uid_validity => return Ok(UidValidityCheck::Unchanged),
            Some(_) => UidValidityCheck::Changed {
                purged: self.purge_mailbox(account_id, mailbox)?,
            },
            None => UidValidityCheck::FirstSeen,
        };
        self.conn.execute(
            "INSERT INTO mailbox_sync_state (account_id, mailbox, uid_validity, highest_modseq)
             VALUES (?1, ?2, ?3, NULL)
             ON CONFLICT(account_id, mailbox) DO UPDATE SET
                uid_validity = excluded.uid_validity,
                highest_modseq = NULL",
            params![account_id, mailbox, server_uid_validity as i64],
        )?;
        Ok(outcome)
    }

    /// Removes every local row (messages, FTS, attachments) for one server
    /// mailbox and forgets its sync state and the changes waiting to reach it by
    /// UID. Returns the number of messages.
    pub fn purge_mailbox(&mut self, account_id: &str, mailbox: &str) -> anyhow::Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM messages_fts WHERE msg_id IN
                (SELECT id FROM messages WHERE account_id = ?1 AND imap_mailbox = ?2)",
            params![account_id, mailbox],
        )?;
        tx.execute(
            "DELETE FROM attachment_parts WHERE message_id IN
                (SELECT id FROM messages WHERE account_id = ?1 AND imap_mailbox = ?2)",
            params![account_id, mailbox],
        )?;
        tx.execute(
            "DELETE FROM message_refs WHERE row_id IN
                (SELECT id FROM messages WHERE account_id = ?1 AND imap_mailbox = ?2)",
            params![account_id, mailbox],
        )?;
        let removed = tx.execute(
            "DELETE FROM messages WHERE account_id = ?1 AND imap_mailbox = ?2",
            params![account_id, mailbox],
        )?;
        tx.execute(
            "DELETE FROM mailbox_sync_state WHERE account_id = ?1 AND mailbox = ?2",
            params![account_id, mailbox],
        )?;
        crate::pending_ops::forget_ops_in_mailbox(&tx, account_id, mailbox)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Server UIDs of the locally cached messages of `mailbox`, ascending.
    pub fn local_uids(&self, account_id: &str, mailbox: &str) -> anyhow::Result<Vec<u32>> {
        let mut stmt = self.conn.prepare(
            "SELECT imap_uid FROM messages
             WHERE account_id = ?1 AND imap_mailbox = ?2 AND imap_uid > 0
             ORDER BY imap_uid ASC",
        )?;
        let rows = stmt.query_map(params![account_id, mailbox], |row| row.get::<_, i64>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(uid) = u32::try_from(r?) {
                out.push(uid);
            }
        }
        Ok(out)
    }

    /// Server mailboxes of `account_id` that have cached messages.
    pub fn mailboxes_with_local_rows(&self, account_id: &str) -> anyhow::Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT imap_mailbox FROM messages
             WHERE account_id = ?1 AND imap_mailbox != '' AND imap_uid > 0
             ORDER BY imap_mailbox",
        )?;
        let rows = stmt.query_map(params![account_id], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Applies server flag state to cached messages. Returns how many rows
    /// actually changed.
    pub fn apply_server_flags(
        &mut self,
        account_id: &str,
        mailbox: &str,
        updates: &[ServerFlags],
    ) -> anyhow::Result<usize> {
        let tx = self.conn.transaction()?;
        let mut changed = 0usize;
        {
            let mut stmt = tx.prepare(
                "UPDATE messages SET unread = ?1, flagged = ?2
                 WHERE account_id = ?3 AND imap_mailbox = ?4 AND imap_uid = ?5
                   AND (unread != ?1 OR flagged != ?2)",
            )?;
            for u in updates {
                changed += stmt.execute(params![
                    u.unread as i64,
                    u.flagged as i64,
                    account_id,
                    mailbox,
                    u.uid as i64
                ])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// [`Self::apply_server_flags`] for a sync that began reading the server at
    /// `since` (Unix seconds), except on messages that local changes still
    /// waiting for the server act on, or that changes finished since then acted
    /// on: the cache already shows those changes, and what the server said may
    /// predate them. Returns how many rows changed and whether any update was
    /// held back (the caller then reads those messages again next time).
    pub fn merge_server_flags(
        &mut self,
        account_id: &str,
        mailbox: &str,
        updates: &[ServerFlags],
        since: i64,
    ) -> anyhow::Result<(usize, bool)> {
        let held = self.held_changes(account_id, mailbox, since)?;
        let kept: Vec<ServerFlags> = updates
            .iter()
            .copied()
            .filter(|u| !held.holds_flags(u.uid))
            .collect();
        let changed = self.apply_server_flags(account_id, mailbox, &kept)?;
        Ok((changed, kept.len() < updates.len()))
    }

    /// Which of `uids` in `mailbox` a sync may download: not the messages
    /// deleted or moved away here while that change waits for the server.
    pub fn downloadable_uids(
        &self,
        account_id: &str,
        mailbox: &str,
        uids: &[u32],
    ) -> anyhow::Result<Vec<u32>> {
        let held = self.held_changes(account_id, mailbox, crate::storage::now_epoch_secs())?;
        Ok(uids
            .iter()
            .copied()
            .filter(|u| !held.all_removed && !held.removed.contains(u))
            .collect())
    }

    /// Deletes cached messages (with FTS rows and attachment blobs) of
    /// `mailbox` by server UID. Returns how many messages were removed.
    pub fn delete_local_uids(
        &mut self,
        account_id: &str,
        mailbox: &str,
        uids: &[u32],
    ) -> anyhow::Result<usize> {
        if uids.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut ids = Vec::new();
        for &uid in uids {
            if let Some(id) = row_id_for_uid(&tx, account_id, mailbox, uid)? {
                ids.push(id);
            }
        }
        let removed = delete_rows_by_id(&tx, &ids)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Sets the role of the cached rows at these UIDs (a move into a folder whose rows
    /// should not keep the role they had).
    pub fn set_folder_for_uids(
        &mut self,
        account_id: &str,
        mailbox: &str,
        uids: &[u32],
        role: crate::model::FolderRole,
    ) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        for &uid in uids {
            tx.execute(
                "UPDATE messages SET folder = ?1
                 WHERE account_id = ?2 AND imap_mailbox = ?3 AND imap_uid = ?4",
                params![role.as_db_str(), account_id, mailbox, uid as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Rewrites cached messages after a server-side MOVE/COPY that reported
    /// COPYUID: each `(src_uid, dest_uid)` row moves from `src_mailbox` to
    /// `dest_mailbox` with its new UID (and matching row id, FTS and
    /// attachment keys). If the destination row already exists (a sync got
    /// there first), the stale source row is dropped instead. Returns the
    /// number of source rows handled.
    pub fn relocate_local_uids(
        &mut self,
        account_id: &str,
        src_mailbox: &str,
        dest_mailbox: &str,
        mapping: &[(u32, u32)],
    ) -> anyhow::Result<usize> {
        let tx = self.conn.transaction()?;
        let mut handled = 0usize;
        for &(src_uid, dest_uid) in mapping {
            let Some(old_id) = row_id_for_uid(&tx, account_id, src_mailbox, src_uid)? else {
                continue;
            };
            rehome_row(&tx, &old_id, account_id, dest_mailbox, dest_uid)?;
            handled += 1;
        }
        tx.commit()?;
        Ok(handled)
    }

    /// Ties a locally recorded message (e.g. the Sent copy written by
    /// `record_local_sent`, which has no server UID) to the server copy at
    /// `mailbox`/`uid`, so the next sync does not download a duplicate.
    /// Returns false when no row with `local_id` exists.
    pub fn bind_local_row_to_server(
        &mut self,
        local_id: &str,
        account_id: &str,
        mailbox: &str,
        uid: u32,
    ) -> anyhow::Result<bool> {
        let tx = self.conn.transaction()?;
        let exists = tx
            .query_row(
                "SELECT 1 FROM messages WHERE id = ?1 AND account_id = ?2",
                params![local_id, account_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if exists {
            rehome_row(&tx, local_id, account_id, mailbox, uid)?;
        }
        tx.commit()?;
        Ok(exists)
    }
}

/// Points row `old_id` at `dest_mailbox`/`dest_uid` (new row id, FTS and
/// attachment keys follow). If the destination row already exists (a sync
/// got there first), the stale row is dropped instead.
fn rehome_row(
    tx: &Transaction<'_>,
    old_id: &str,
    account_id: &str,
    dest_mailbox: &str,
    dest_uid: u32,
) -> anyhow::Result<()> {
    let new_id = message_row_id(account_id, dest_mailbox, dest_uid);
    if new_id == old_id {
        return Ok(());
    }
    let dest_taken = row_id_for_uid(tx, account_id, dest_mailbox, dest_uid)?.is_some()
        || tx
            .query_row("SELECT 1 FROM messages WHERE id = ?1", params![new_id], |_| Ok(()))
            .optional()?
            .is_some();
    if dest_taken {
        delete_rows_by_id(tx, &[old_id.to_string()])?;
        return Ok(());
    }
    tx.execute(
        "UPDATE messages SET id = ?1, imap_mailbox = ?2, imap_uid = ?3 WHERE id = ?4",
        params![new_id, dest_mailbox, dest_uid as i64, old_id],
    )?;
    tx.execute(
        "UPDATE messages_fts SET msg_id = ?1 WHERE msg_id = ?2",
        params![new_id, old_id],
    )?;
    tx.execute(
        "UPDATE attachment_parts SET message_id = ?1 WHERE message_id = ?2",
        params![new_id, old_id],
    )?;
    tx.execute(
        "UPDATE message_refs SET row_id = ?1 WHERE row_id = ?2",
        params![new_id, old_id],
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::FolderRole;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(crate) struct TempDb {
        pub db: MailDb,
        pub dir: PathBuf,
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    pub(crate) fn temp_db() -> TempDb {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "filamentmail-db-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let db = MailDb::open(&dir.join("mail.db")).unwrap();
        TempDb { db, dir }
    }

    /// Inserts one server-backed message through the normal parse/upsert path.
    pub(crate) fn insert_msg(
        db: &mut MailDb,
        account: &str,
        mailbox: &str,
        uid: u32,
        unread: bool,
        flagged: bool,
    ) {
        let raw = format!(
            "Message-ID: <m{uid}@{mailbox}.test>\r\nFrom: A <a@example.com>\r\nTo: b@example.com\r\n\
             Subject: Hello {uid}\r\nDate: Mon, 2 Mar 2026 10:00:00 +0000\r\n\r\nBody {uid} searchable\r\n"
        );
        let parsed = crate::mime::parse_rfc822(
            raw.as_bytes(),
            account,
            FolderRole::Inbox,
            mailbox,
            uid,
            unread,
            flagged,
        );
        db.upsert_parsed_email(&parsed).unwrap();
        let id = message_row_id(account, mailbox, uid);
        db.conn
            .execute(
                "INSERT INTO attachment_parts (message_id, part_index, filename, mime_type, content_id, inline, data)
                 VALUES (?1, 0, 'a.txt', 'text/plain', NULL, 0, x'00')",
                params![id],
            )
            .unwrap();
    }

    fn count(db: &MailDb, sql: &str, id: &str) -> i64 {
        db.conn.query_row(sql, params![id], |r| r.get(0)).unwrap()
    }

    fn flags_of(db: &MailDb, account: &str, mailbox: &str, uid: u32) -> (bool, bool) {
        db.conn
            .query_row(
                "SELECT unread, flagged FROM messages
                 WHERE account_id = ?1 AND imap_mailbox = ?2 AND imap_uid = ?3",
                params![account, mailbox, uid as i64],
                |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, i64>(1)? != 0)),
            )
            .unwrap()
    }

    #[test]
    fn schema_is_idempotent() {
        let t = temp_db();
        t.db.init_sync_state_schema().unwrap();
        t.db.init_sync_state_schema().unwrap();
        assert_eq!(
            t.db.mailbox_sync_state("a", "INBOX").unwrap(),
            MailboxSyncState::default()
        );
    }

    #[test]
    fn uid_validity_first_seen_unchanged_then_changed_purges_only_that_mailbox() {
        let mut t = temp_db();
        insert_msg(&mut t.db, "a", "INBOX", 1, true, false);
        insert_msg(&mut t.db, "a", "INBOX", 2, false, false);
        insert_msg(&mut t.db, "a", "Archive", 1, false, false);
        insert_msg(&mut t.db, "b", "INBOX", 1, false, false);

        assert_eq!(
            t.db.check_uid_validity("a", "INBOX", 100).unwrap(),
            UidValidityCheck::FirstSeen
        );
        t.db.set_mailbox_highest_modseq("a", "INBOX", Some(42)).unwrap();
        assert_eq!(
            t.db.check_uid_validity("a", "INBOX", 100).unwrap(),
            UidValidityCheck::Unchanged
        );
        assert_eq!(
            t.db.mailbox_sync_state("a", "INBOX").unwrap(),
            MailboxSyncState {
                uid_validity: Some(100),
                highest_modseq: Some(42)
            }
        );

        assert_eq!(
            t.db.check_uid_validity("a", "INBOX", 200).unwrap(),
            UidValidityCheck::Changed { purged: 2 }
        );
        assert!(t.db.local_uids("a", "INBOX").unwrap().is_empty());
        assert_eq!(t.db.local_uids("a", "Archive").unwrap(), vec![1]);
        assert_eq!(t.db.local_uids("b", "INBOX").unwrap(), vec![1]);
        let gone = message_row_id("a", "INBOX", 1);
        assert_eq!(count(&t.db, "SELECT COUNT(*) FROM messages_fts WHERE msg_id = ?1", &gone), 0);
        assert_eq!(
            count(&t.db, "SELECT COUNT(*) FROM attachment_parts WHERE message_id = ?1", &gone),
            0
        );
        assert_eq!(
            t.db.mailbox_sync_state("a", "INBOX").unwrap(),
            MailboxSyncState {
                uid_validity: Some(200),
                highest_modseq: None
            }
        );
        // FTS no longer finds the purged mail, but still finds the rest.
        let hits = t.db.search_fts_thread_ids("searchable").unwrap();
        assert!(!hits.is_empty());
    }

    #[test]
    fn apply_server_flags_counts_only_real_changes() {
        let mut t = temp_db();
        insert_msg(&mut t.db, "a", "INBOX", 1, true, false);
        insert_msg(&mut t.db, "a", "INBOX", 2, true, false);
        insert_msg(&mut t.db, "a", "INBOX", 3, false, true);

        let changed = t
            .db
            .apply_server_flags(
                "a",
                "INBOX",
                &[
                    ServerFlags { uid: 1, unread: false, flagged: false },
                    ServerFlags { uid: 2, unread: true, flagged: false },
                    ServerFlags { uid: 3, unread: false, flagged: false },
                    ServerFlags { uid: 99, unread: false, flagged: true },
                ],
            )
            .unwrap();
        assert_eq!(changed, 2);
        assert_eq!(flags_of(&t.db, "a", "INBOX", 1), (false, false));
        assert_eq!(flags_of(&t.db, "a", "INBOX", 2), (true, false));
        assert_eq!(flags_of(&t.db, "a", "INBOX", 3), (false, false));
    }

    #[test]
    fn sync_leaves_alone_what_local_changes_are_still_sending() {
        use crate::imap_worker::ImapCommand;
        let mut t = temp_db();
        for uid in 1..=3 {
            insert_msg(&mut t.db, "acc", "INBOX", uid, true, false);
        }
        // Read here (1), archived here (2), still waiting for the server.
        t.db.conn
            .execute(
                "UPDATE messages SET unread = 0 WHERE imap_uid IN (1, 2)",
                [],
            )
            .unwrap();
        let read =
            t.db.enqueue_op(
                "acc",
                &ImapCommand::SetFlags {
                    mailbox: "INBOX".into(),
                    uids: vec![1],
                    unread: false,
                    flagged: false,
                },
            )
            .unwrap();
        t.db.enqueue_op(
            "acc",
            &ImapCommand::Move {
                mailbox: "INBOX".into(),
                uids: vec![2],
                target: FolderRole::Archive,
            },
        )
        .unwrap();
        t.db.enqueue_op(
            "acc",
            &ImapCommand::Delete {
                mailbox: "INBOX".into(),
                uids: vec![7],
            },
        )
        .unwrap();

        // The server hasn't heard yet: all three still unread there, 3 flagged.
        let server = [
            ServerFlags {
                uid: 1,
                unread: true,
                flagged: false,
            },
            ServerFlags {
                uid: 2,
                unread: true,
                flagged: false,
            },
            ServerFlags {
                uid: 3,
                unread: true,
                flagged: true,
            },
        ];
        let started = crate::storage::now_epoch_secs();
        let merged =
            t.db.merge_server_flags("acc", "INBOX", &server, started)
                .unwrap();
        assert_eq!(merged, (1, true));
        assert_eq!(
            flags_of(&t.db, "acc", "INBOX", 1),
            (false, false),
            "the read stays read"
        );
        assert_eq!(flags_of(&t.db, "acc", "INBOX", 2), (false, false));
        assert_eq!(
            flags_of(&t.db, "acc", "INBOX", 3),
            (true, true),
            "the rest follow the server"
        );
        // Nothing is held in another mailbox.
        assert_eq!(
            t.db.merge_server_flags("acc", "Archive", &server, started)
                .unwrap(),
            (0, false)
        );

        // A message deleted here is not downloaded again while the delete waits.
        assert_eq!(
            t.db.downloadable_uids("acc", "INBOX", &[6, 7, 8]).unwrap(),
            vec![6, 8]
        );
        assert_eq!(
            t.db.downloadable_uids("acc", "Sent", &[7]).unwrap(),
            vec![7]
        );

        // Once the server has the read, a sync that read the server before that
        // still doesn't apply its stale flags; one that read after does.
        t.db.finish_ops(&[read]).unwrap();
        assert!(
            t.db.merge_server_flags("acc", "INBOX", &server[..1], started)
                .unwrap()
                .1
        );
        assert_eq!(flags_of(&t.db, "acc", "INBOX", 1), (false, false));
        let merged =
            t.db.merge_server_flags("acc", "INBOX", &server[..1], started + 60)
                .unwrap();
        assert_eq!(merged, (1, false));
        assert_eq!(flags_of(&t.db, "acc", "INBOX", 1), (true, false));
    }

    #[test]
    fn set_folder_for_uids_retags_only_those_rows() {
        let mut t = temp_db();
        insert_msg(&mut t.db, "a", "Work", 1, false, false);
        insert_msg(&mut t.db, "a", "Work", 2, false, false);
        t.db.set_folder_for_uids("a", "Work", &[2], crate::model::FolderRole::Custom).unwrap();
        let role = |uid: u32| -> String {
            t.db.conn
                .query_row(
                    "SELECT folder FROM messages WHERE imap_mailbox = 'Work' AND imap_uid = ?1",
                    [uid],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(role(2), "custom");
        assert_ne!(role(1), "custom");
    }

    #[test]
    fn delete_local_uids_removes_rows_fts_and_blobs() {
        let mut t = temp_db();
        for uid in 1..=4 {
            insert_msg(&mut t.db, "a", "INBOX", uid, false, false);
        }
        assert_eq!(t.db.delete_local_uids("a", "INBOX", &[2, 4, 7]).unwrap(), 2);
        assert_eq!(t.db.local_uids("a", "INBOX").unwrap(), vec![1, 3]);
        let gone = message_row_id("a", "INBOX", 2);
        assert_eq!(count(&t.db, "SELECT COUNT(*) FROM messages_fts WHERE msg_id = ?1", &gone), 0);
        assert_eq!(
            count(&t.db, "SELECT COUNT(*) FROM attachment_parts WHERE message_id = ?1", &gone),
            0
        );
        assert_eq!(t.db.mailboxes_with_local_rows("a").unwrap(), vec!["INBOX".to_string()]);
    }

    #[test]
    fn relocate_rewrites_mailbox_uid_and_keys() {
        let mut t = temp_db();
        insert_msg(&mut t.db, "a", "INBOX", 10, false, true);
        insert_msg(&mut t.db, "a", "INBOX", 11, false, false);
        // Destination already has UID 501 (e.g. a sync fetched it first).
        insert_msg(&mut t.db, "a", "Trash", 501, false, false);

        let handled = t
            .db
            .relocate_local_uids("a", "INBOX", "Trash", &[(10, 500), (11, 501), (12, 502)])
            .unwrap();
        assert_eq!(handled, 2);
        assert!(t.db.local_uids("a", "INBOX").unwrap().is_empty());
        assert_eq!(t.db.local_uids("a", "Trash").unwrap(), vec![500, 501]);
        assert_eq!(flags_of(&t.db, "a", "Trash", 500), (false, true));

        let new_id = message_row_id("a", "Trash", 500);
        let old_id = message_row_id("a", "INBOX", 10);
        assert_eq!(count(&t.db, "SELECT COUNT(*) FROM messages_fts WHERE msg_id = ?1", &new_id), 1);
        assert_eq!(count(&t.db, "SELECT COUNT(*) FROM messages_fts WHERE msg_id = ?1", &old_id), 0);
        assert_eq!(
            count(&t.db, "SELECT COUNT(*) FROM attachment_parts WHERE message_id = ?1", &new_id),
            1
        );
        assert_eq!(count(&t.db, "SELECT COUNT(*) FROM messages WHERE id = ?1", &new_id), 1);
    }

    #[test]
    fn bind_local_sent_row_to_appended_uid() {
        let mut t = temp_db();
        let local_id = t
            .db
            .record_local_sent(
                "a",
                crate::model::Address::from_email("me@example.com"),
                vec![crate::model::Address::from_email("b@example.com")],
                "Hi",
                "body",
                None,
                Some("<hi@example.com>"),
            )
            .unwrap();
        assert!(t.db.bind_local_row_to_server(&local_id, "a", "Sent", 77).unwrap());
        assert_eq!(t.db.local_uids("a", "Sent").unwrap(), vec![77]);
        assert!(!t.db.bind_local_row_to_server(&local_id, "a", "Sent", 78).unwrap());
        let new_id = message_row_id("a", "Sent", 77);
        assert_eq!(count(&t.db, "SELECT COUNT(*) FROM messages_fts WHERE msg_id = ?1", &new_id), 1);
    }
}
