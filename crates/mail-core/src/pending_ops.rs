//! Changes made in the app that the server has yet to hear about.
//!
//! Triage changes the cache at once and the account's [`crate::ImapWorker`] then
//! tells the server. Each [`ImapCommand`] is written to the `pending_ops` table
//! before the worker is woken, and marked done only once the server has it, so a
//! change made offline (or just before the app was closed) waits until it can be
//! sent, in the order it was made. A sync leaves alone what pending ops are about
//! to change ([`MailDb::held_changes`]), so it can't undo them in the meantime.

use crate::imap_worker::ImapCommand;
use crate::storage::{MailDb, now_epoch_secs};
use rusqlite::{Transaction, params};
use std::collections::HashSet;

/// How long finished ops are kept. A sync that read the server's flags before an
/// op reached it applies them after; the kept op still holds those messages.
const DONE_KEPT_SECS: i64 = 15 * 60;

/// One change waiting for the server, in queue order (`seq`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOp {
    pub seq: i64,
    pub cmd: ImapCommand,
}

/// What a sync of one mailbox leaves alone while local changes are on their way.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeldChanges {
    /// Every message's read state (a pending "mark all read").
    pub all_flags: bool,
    /// Messages whose read/flagged state the cache knows better than the server.
    pub flags: HashSet<u32>,
    /// Messages deleted or moved away here, not to be downloaded again.
    pub removed: HashSet<u32>,
    /// Every message of the mailbox (a pending "empty").
    pub all_removed: bool,
}

impl HeldChanges {
    pub fn holds_flags(&self, uid: u32) -> bool {
        self.all_flags || self.flags.contains(&uid)
    }

    fn add(&mut self, cmd: &ImapCommand, mailbox: &str) {
        match cmd {
            ImapCommand::SetFlags {
                mailbox: m, uids, ..
            }
            | ImapCommand::MarkRead { mailbox: m, uids }
                if m == mailbox =>
            {
                self.flags.extend(uids);
            }
            ImapCommand::MarkAllRead { mailbox: m } if m == mailbox => self.all_flags = true,
            ImapCommand::EmptyMailbox { mailbox: m } if m == mailbox => {
                self.all_flags = true;
                self.all_removed = true;
            }
            ImapCommand::Move {
                mailbox: m, uids, ..
            }
            | ImapCommand::MoveToMailbox {
                mailbox: m, uids, ..
            }
            | ImapCommand::Delete { mailbox: m, uids }
                if m == mailbox =>
            {
                self.flags.extend(uids);
                self.removed.extend(uids);
            }
            ImapCommand::SaveDraft { replaces, .. } => {
                for (m, uid) in replaces {
                    if m == mailbox {
                        self.flags.insert(*uid);
                        self.removed.insert(*uid);
                    }
                }
            }
            _ => {}
        }
    }
}

impl ImapCommand {
    /// The `kind` column of a queued op.
    fn kind(&self) -> &'static str {
        match self {
            Self::SetFlags { .. } => "set_flags",
            Self::Move { .. } => "move",
            Self::MoveToMailbox { .. } => "move_to_mailbox",
            Self::Delete { .. } => "delete",
            Self::MarkRead { .. } => "mark_read",
            Self::MarkAllRead { .. } => "mark_all_read",
            Self::EmptyMailbox { .. } => "empty_mailbox",
            Self::AppendSent { .. } => "append_sent",
            Self::SaveDraft { .. } => "save_draft",
        }
    }

    /// The server mailbox whose messages the op acts on, if it is one.
    fn source_mailbox(&self) -> Option<&str> {
        match self {
            Self::SetFlags { mailbox, .. }
            | Self::Move { mailbox, .. }
            | Self::MoveToMailbox { mailbox, .. }
            | Self::Delete { mailbox, .. }
            | Self::MarkRead { mailbox, .. }
            | Self::MarkAllRead { mailbox }
            | Self::EmptyMailbox { mailbox } => Some(mailbox),
            Self::AppendSent { .. } | Self::SaveDraft { .. } => None,
        }
    }
}

fn decode(json: &str, payload: Option<Vec<u8>>) -> Option<ImapCommand> {
    let mut cmd: ImapCommand = serde_json::from_str(json).ok()?;
    if let ImapCommand::AppendSent { raw, .. } = &mut cmd {
        *raw = payload?;
    }
    Some(cmd)
}

impl MailDb {
    /// Queues `cmd` for the account's server, after everything already waiting.
    /// A draft save replaces the earlier saves of the same draft that are still
    /// waiting (the worker uploads whatever the draft holds when it runs), taking
    /// over the server copies they were to delete. Returns the op's `seq`.
    pub fn enqueue_op(&self, account_id: &str, cmd: &ImapCommand) -> anyhow::Result<i64> {
        if let ImapCommand::EmptyMailbox { mailbox } = cmd {
            anyhow::ensure!(
                crate::empty_folder::is_emptiable_mailbox(mailbox),
                "refusing to empty {mailbox}"
            );
        }
        let tx = self.conn.unchecked_transaction()?;
        let mut cmd = cmd.clone();
        if let ImapCommand::SaveDraft {
            message_id,
            replaces,
        } = &mut cmd
        {
            let mut earlier: Vec<(String, u32)> = Vec::new();
            let mut folded: Vec<i64> = Vec::new();
            {
                let mut stmt = tx.prepare(
                    "SELECT seq, op_json FROM pending_ops
                     WHERE account_id = ?1 AND kind = 'save_draft' AND done_at IS NULL
                     ORDER BY seq",
                )?;
                let rows = stmt.query_map(params![account_id], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (seq, json) = row?;
                    if let Some(ImapCommand::SaveDraft {
                        message_id: m,
                        replaces: r,
                    }) = decode(&json, None)
                        && m == *message_id
                    {
                        folded.push(seq);
                        for copy in r {
                            if !earlier.contains(&copy) {
                                earlier.push(copy);
                            }
                        }
                    }
                }
            }
            for copy in replaces.drain(..) {
                if !earlier.contains(&copy) {
                    earlier.push(copy);
                }
            }
            *replaces = earlier;
            for seq in folded {
                tx.execute("DELETE FROM pending_ops WHERE seq = ?1", params![seq])?;
            }
        }
        // AppendSent's message goes beside the JSON as a blob.
        let payload = match &cmd {
            ImapCommand::AppendSent { raw, .. } => Some(raw.as_slice()),
            _ => None,
        };
        tx.execute(
            "INSERT INTO pending_ops (account_id, kind, mailbox, op_json, payload, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                account_id,
                cmd.kind(),
                cmd.source_mailbox(),
                serde_json::to_string(&cmd)?,
                payload,
                now_epoch_secs(),
            ],
        )?;
        let seq = tx.last_insert_rowid();
        tx.commit()?;
        Ok(seq)
    }

    /// The account's ops still waiting for the server, oldest first. An op this
    /// build can't read (written by a newer one) is dropped.
    pub fn pending_ops(&self, account_id: &str) -> anyhow::Result<Vec<PendingOp>> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, op_json, payload FROM pending_ops
             WHERE account_id = ?1 AND done_at IS NULL ORDER BY seq",
        )?;
        let rows = stmt.query_map(params![account_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<Vec<u8>>>(2)?,
            ))
        })?;
        let mut ops = Vec::new();
        let mut unreadable = Vec::new();
        for row in rows {
            let (seq, json, payload) = row?;
            match decode(&json, payload) {
                Some(cmd) => ops.push(PendingOp { seq, cmd }),
                None => unreadable.push(seq),
            }
        }
        if !unreadable.is_empty() {
            self.finish_ops(&unreadable)?;
        }
        Ok(ops)
    }

    /// Marks ops done: the server has them, or refused them for good.
    pub fn finish_ops(&self, seqs: &[i64]) -> anyhow::Result<()> {
        let now = now_epoch_secs();
        let tx = self.conn.unchecked_transaction()?;
        for seq in seqs {
            tx.execute(
                "UPDATE pending_ops SET done_at = ?1, payload = NULL WHERE seq = ?2",
                params![now, seq],
            )?;
        }
        tx.execute(
            "DELETE FROM pending_ops WHERE done_at IS NOT NULL AND done_at < ?1",
            params![now - DONE_KEPT_SECS],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// How many of the account's ops are waiting for the server.
    pub fn pending_op_count(&self, account_id: &str) -> anyhow::Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM pending_ops WHERE account_id = ?1 AND done_at IS NULL",
            params![account_id],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    /// Accounts with ops waiting for the server.
    pub fn accounts_with_pending_ops(&self) -> anyhow::Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT account_id FROM pending_ops WHERE done_at IS NULL ORDER BY account_id",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What a sync of `mailbox` must not overwrite or bring back: messages that
    /// ops still waiting for the server act on, and those that ops finished at or
    /// after `since` (Unix seconds) acted on. Pass the time the sync began reading
    /// the server: what it read may predate those ops.
    pub fn held_changes(
        &self,
        account_id: &str,
        mailbox: &str,
        since: i64,
    ) -> anyhow::Result<HeldChanges> {
        let mut stmt = self.conn.prepare(
            "SELECT op_json FROM pending_ops
             WHERE account_id = ?1 AND (mailbox = ?2 OR kind = 'save_draft')
               AND (done_at IS NULL OR done_at >= ?3)",
        )?;
        let rows = stmt.query_map(params![account_id, mailbox, since], |r| {
            r.get::<_, String>(0)
        })?;
        let mut held = HeldChanges::default();
        for json in rows {
            if let Some(cmd) = decode(&json?, None) {
                held.add(&cmd, mailbox);
            }
        }
        Ok(held)
    }
}

/// Drops the waiting ops that act on `mailbox` by UID: its cache was purged
/// (UIDVALIDITY changed, or the mailbox is gone), so those UIDs may now name other
/// messages. Draft saves keep going without the copies there they were to delete.
pub(crate) fn forget_ops_in_mailbox(
    tx: &Transaction<'_>,
    account_id: &str,
    mailbox: &str,
) -> anyhow::Result<()> {
    tx.execute(
        "DELETE FROM pending_ops WHERE account_id = ?1 AND mailbox = ?2 AND done_at IS NULL",
        params![account_id, mailbox],
    )?;
    let mut rewrites = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT seq, op_json FROM pending_ops
             WHERE account_id = ?1 AND kind = 'save_draft' AND done_at IS NULL",
        )?;
        let rows = stmt.query_map(params![account_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (seq, json) = row?;
            if let Some(ImapCommand::SaveDraft {
                message_id,
                mut replaces,
            }) = decode(&json, None)
                && replaces.iter().any(|(m, _)| m == mailbox)
            {
                replaces.retain(|(m, _)| m != mailbox);
                rewrites.push((
                    seq,
                    ImapCommand::SaveDraft {
                        message_id,
                        replaces,
                    },
                ));
            }
        }
    }
    for (seq, cmd) in rewrites {
        tx.execute(
            "UPDATE pending_ops SET op_json = ?1 WHERE seq = ?2",
            params![serde_json::to_string(&cmd)?, seq],
        )?;
    }
    Ok(())
}

/// The `pending_ops` table (schema migration 7).
pub(crate) fn create_table(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS pending_ops (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            account_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            mailbox TEXT,
            op_json TEXT NOT NULL,
            payload BLOB,
            created_at INTEGER NOT NULL,
            done_at INTEGER
         );
         CREATE INDEX IF NOT EXISTS idx_pending_ops_account
            ON pending_ops(account_id, done_at, seq);",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FolderRole;
    use crate::sync_state::tests::temp_db;

    fn flags(uids: &[u32]) -> ImapCommand {
        ImapCommand::SetFlags {
            mailbox: "INBOX".into(),
            uids: uids.to_vec(),
            unread: false,
            flagged: false,
        }
    }

    fn save(message_id: &str, replaces: &[(&str, u32)]) -> ImapCommand {
        ImapCommand::SaveDraft {
            message_id: message_id.into(),
            replaces: replaces.iter().map(|&(m, u)| (m.to_string(), u)).collect(),
        }
    }

    fn cmds(db: &MailDb, account: &str) -> Vec<ImapCommand> {
        db.pending_ops(account)
            .unwrap()
            .into_iter()
            .map(|op| op.cmd)
            .collect()
    }

    #[test]
    fn ops_survive_reopening_in_order_until_finished() {
        let t = temp_db();
        let path = t.dir.join("mail.db");
        let archive = ImapCommand::Move {
            mailbox: "INBOX".into(),
            uids: vec![3],
            target: FolderRole::Archive,
        };
        let sent = ImapCommand::AppendSent {
            raw: b"Subject: hi\r\n\r\nbody".to_vec(),
            local_row_id: Some("local:a:1".into()),
        };
        let first = t.db.enqueue_op("a", &flags(&[1, 2])).unwrap();
        t.db.enqueue_op("a", &archive).unwrap();
        t.db.enqueue_op("b", &flags(&[9])).unwrap();
        t.db.enqueue_op("a", &sent).unwrap();

        // Another connection (the app after a restart) sees the same queue.
        let other = MailDb::open(&path).unwrap();
        assert_eq!(
            cmds(&other, "a"),
            vec![flags(&[1, 2]), archive.clone(), sent.clone()]
        );
        assert_eq!(other.pending_op_count("a").unwrap(), 3);
        assert_eq!(other.accounts_with_pending_ops().unwrap(), vec!["a", "b"]);

        other.finish_ops(&[first]).unwrap();
        assert_eq!(cmds(&t.db, "a"), vec![archive, sent]);
        assert_eq!(t.db.pending_op_count("a").unwrap(), 2);
    }

    #[test]
    fn a_draft_save_replaces_earlier_saves_of_the_same_draft() {
        let t = temp_db();
        t.db.enqueue_op("a", &save("d1", &[])).unwrap();
        t.db.enqueue_op("a", &flags(&[4])).unwrap();
        t.db.enqueue_op("a", &save("d2", &[("Drafts", 3)])).unwrap();
        t.db.enqueue_op("a", &save("d1", &[("Drafts", 7)])).unwrap();
        t.db.enqueue_op("a", &save("d1", &[("Drafts", 8), ("Drafts", 7)]))
            .unwrap();
        assert_eq!(
            cmds(&t.db, "a"),
            vec![
                flags(&[4]),
                save("d2", &[("Drafts", 3)]),
                save("d1", &[("Drafts", 7), ("Drafts", 8)]),
            ]
        );
    }

    #[test]
    fn held_changes_cover_waiting_and_just_finished_ops() {
        let t = temp_db();
        let read = t.db.enqueue_op("a", &flags(&[1])).unwrap();
        t.db.enqueue_op(
            "a",
            &ImapCommand::Delete {
                mailbox: "INBOX".into(),
                uids: vec![5],
            },
        )
        .unwrap();
        t.db.enqueue_op("a", &save("d", &[("Drafts", 9), ("INBOX", 6)]))
            .unwrap();
        t.db.enqueue_op(
            "a",
            &ImapCommand::MarkRead {
                mailbox: "Other".into(),
                uids: vec![2],
            },
        )
        .unwrap();
        t.db.enqueue_op("b", &flags(&[3])).unwrap();

        let held = t.db.held_changes("a", "INBOX", 0).unwrap();
        assert!(!held.all_flags);
        assert_eq!(held.flags, HashSet::from([1, 5, 6]));
        assert_eq!(held.removed, HashSet::from([5, 6]));
        assert!(!held.holds_flags(2) && !held.holds_flags(3));

        // A finished op still holds its messages for a sync that read the
        // server before it finished, but not for one that read after.
        t.db.finish_ops(&[read]).unwrap();
        let now = now_epoch_secs();
        assert!(
            t.db.held_changes("a", "INBOX", now - 5)
                .unwrap()
                .holds_flags(1)
        );
        assert!(
            !t.db
                .held_changes("a", "INBOX", now + 5)
                .unwrap()
                .holds_flags(1)
        );

        t.db.enqueue_op(
            "a",
            &ImapCommand::MarkAllRead {
                mailbox: "Other".into(),
            },
        )
        .unwrap();
        let other = t.db.held_changes("a", "Other", now).unwrap();
        assert!(other.all_flags && other.holds_flags(77));
    }

    #[test]
    fn emptying_a_mailbox_is_queued_and_holds_the_whole_mailbox() {
        let t = temp_db();
        let empty = ImapCommand::EmptyMailbox {
            mailbox: "Trash".into(),
        };
        t.db.enqueue_op("a", &empty).unwrap();
        assert_eq!(cmds(&t.db, "a"), vec![empty]);
        let now = now_epoch_secs();
        let held = t.db.held_changes("a", "Trash", now).unwrap();
        assert!(held.all_removed && held.holds_flags(5));
        assert!(
            t.db.downloadable_uids("a", "Trash", &[1, 2, 3])
                .unwrap()
                .is_empty()
        );
        // Other mailboxes and accounts are untouched.
        let inbox = t.db.held_changes("a", "INBOX", now).unwrap();
        assert!(!inbox.all_removed);
        assert_eq!(t.db.downloadable_uids("a", "INBOX", &[1, 2]).unwrap(), vec![1, 2]);
        assert_eq!(t.db.downloadable_uids("b", "Trash", &[1]).unwrap(), vec![1]);
    }

    #[test]
    fn purging_a_mailbox_forgets_its_ops() {
        let mut t = temp_db();
        t.db.enqueue_op("a", &flags(&[1])).unwrap();
        t.db.enqueue_op(
            "a",
            &ImapCommand::MarkRead {
                mailbox: "Other".into(),
                uids: vec![2],
            },
        )
        .unwrap();
        t.db.enqueue_op("a", &save("d", &[("Drafts", 9), ("INBOX", 6)]))
            .unwrap();
        t.db.purge_mailbox("a", "INBOX").unwrap();
        assert_eq!(
            cmds(&t.db, "a"),
            vec![
                ImapCommand::MarkRead {
                    mailbox: "Other".into(),
                    uids: vec![2]
                },
                save("d", &[("Drafts", 9)]),
            ]
        );
        t.db.purge_account_data("a").unwrap();
        assert!(cmds(&t.db, "a").is_empty());
    }
}
