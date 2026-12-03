//! Emptying Trash or Junk: which server mailboxes that means, and removing the
//! messages from the cache and the open store before the server is told
//! (`ImapCommand::EmptyMailbox`).

use crate::model::{FolderRole, MailStore};
use crate::storage::MailDb;
use rusqlite::params;

/// Only Trash and Junk are ever emptied.
pub fn is_emptiable_role(role: FolderRole) -> bool {
    matches!(role, FolderRole::Trash | FolderRole::Junk)
}

/// Whether a mailbox name may be emptied at all: never the INBOX, whatever role a
/// stale cache entry gives it.
pub fn is_emptiable_mailbox(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && !name.eq_ignore_ascii_case("INBOX")
}

impl MailStore {
    /// How many conversations `role` shows, for `account_id` or (`None`) every
    /// account: what "Empty Trash" is about to delete.
    pub fn count_threads_in(&self, role: FolderRole, account_id: Option<&str>) -> usize {
        self.threads
            .iter()
            .filter(|t| account_id.is_none_or(|a| t.account_id == a) && t.in_folder(role))
            .count()
    }

    /// The server mailboxes of `role` to empty, as `(account id, mailbox)`: each
    /// account's folder that is Trash (or Junk) by its role in `mailboxes`, and
    /// nothing else. A message's recorded mailbox is never used: it lags behind a
    /// local move (a message just deleted from the Inbox still names INBOX).
    /// Sorted by account.
    pub fn empty_targets(&self, role: FolderRole, account_id: Option<&str>) -> Vec<(String, String)> {
        if !is_emptiable_role(role) {
            return Vec::new();
        }
        let mut out: Vec<(String, String)> = self
            .mailboxes
            .iter()
            .filter(|mb| {
                mb.role == Some(role)
                    && is_emptiable_mailbox(&mb.name)
                    && account_id.is_none_or(|a| mb.account_id == a)
            })
            .map(|mb| (mb.account_id.clone(), mb.name.clone()))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The accounts with conversations in `role` (within `account_id`) but no
    /// folder known to be that role: they can only be emptied in the cache.
    pub fn accounts_without_folder(&self, role: FolderRole, account_id: Option<&str>) -> Vec<String> {
        let with: Vec<&str> = self
            .mailboxes
            .iter()
            .filter(|mb| mb.role == Some(role) && is_emptiable_mailbox(&mb.name))
            .map(|mb| mb.account_id.as_str())
            .collect();
        let mut out: Vec<String> = Vec::new();
        for thread in &self.threads {
            if account_id.is_some_and(|a| thread.account_id != a)
                || !thread.in_folder(role)
                || with.contains(&thread.account_id.as_str())
                || out.contains(&thread.account_id)
            {
                continue;
            }
            out.push(thread.account_id.clone());
        }
        out.sort();
        out
    }

    /// Removes every message `role` shows (for `account_id` or every account) from
    /// the open store, and the conversations left without any. Returns how many
    /// conversations went.
    pub fn empty_role(&mut self, role: FolderRole, account_id: Option<&str>) -> usize {
        let before = self.threads.len();
        self.threads.retain_mut(|t| {
            if account_id.is_some_and(|a| t.account_id != a) || !t.in_folder(role) {
                return true;
            }
            t.messages.retain(|m| !m.in_role(role));
            if t.messages.is_empty() {
                return false;
            }
            t.refresh_state();
            true
        });
        before - self.threads.len()
    }
}

impl MailDb {
    /// Whether the cache knows `mailbox` of the account as its Trash or Junk folder,
    /// the only kind that may be emptied (and never the INBOX).
    pub fn mailbox_is_emptiable(&self, account_id: &str, mailbox: &str) -> anyhow::Result<bool> {
        if !is_emptiable_mailbox(mailbox) {
            return Ok(false);
        }
        Ok(self.load_mailboxes()?.iter().any(|mb| {
            mb.account_id == account_id
                && mb.name == mailbox
                && mb.role.is_some_and(is_emptiable_role)
        }))
    }

    /// Removes every cached message the account has filed under `role` (Trash or
    /// Junk), the way emptying that folder will: the rows of the folder itself, and
    /// those moved there whose move the server has yet to hear of. Returns how many
    /// rows went.
    pub fn empty_local_role(&mut self, account_id: &str, role: FolderRole) -> anyhow::Result<usize> {
        anyhow::ensure!(is_emptiable_role(role), "{} can't be emptied", role.display_name());
        let ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM messages WHERE account_id = ?1 AND folder = ?2")?;
            stmt.query_map(params![account_id, role.as_db_str()], |row| row.get(0))?
                .collect::<Result<_, _>>()?
        };
        let tx = self.conn.transaction()?;
        let removed = crate::sync_state::delete_rows_by_id(&tx, &ids)?;
        tx.commit()?;
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Address, FolderSelection, MailboxInfo, Message, Thread};
    use crate::sync_state::tests::{insert_msg, temp_db};

    fn thread(id: &str, account: &str, role: FolderRole, mailbox: &str) -> Thread {
        let msg = Message {
            id: format!("{id}-m"),
            from: Address::from_email("a@example.com"),
            folder: role,
            imap_mailbox: Some(mailbox.to_string()),
            ..Default::default()
        };
        Thread {
            id: id.to_string(),
            account_id: account.to_string(),
            folder: role,
            imap_mailbox: Some(mailbox.to_string()),
            messages: vec![msg],
            ..Default::default()
        }
    }

    fn store() -> MailStore {
        let mut store = MailStore::default();
        store.mailboxes = vec![
            MailboxInfo {
                account_id: "a".into(),
                name: "Trash".into(),
                delimiter: None,
                role: Some(FolderRole::Trash),
                unread_count: 0,
            },
            MailboxInfo {
                account_id: "b".into(),
                name: "[Gmail]/Trash".into(),
                delimiter: Some("/".into()),
                role: Some(FolderRole::Trash),
                unread_count: 0,
            },
        ];
        store.threads = vec![
            thread("a::1", "a", FolderRole::Trash, "Trash"),
            thread("a::2", "a", FolderRole::Inbox, "INBOX"),
            thread("b::1", "b", FolderRole::Trash, "[Gmail]/Trash"),
            thread("b::2", "b", FolderRole::Junk, "Spam"),
        ];
        store
    }

    fn mailbox(account: &str, name: &str, role: Option<FolderRole>) -> MailboxInfo {
        MailboxInfo {
            account_id: account.into(),
            name: name.into(),
            delimiter: Some("/".into()),
            role,
            unread_count: 0,
        }
    }

    #[test]
    fn counts_and_targets_follow_the_account_filter() {
        let s = store();
        assert_eq!(s.count_threads_in(FolderRole::Trash, None), 2);
        assert_eq!(s.count_threads_in(FolderRole::Trash, Some("a")), 1);
        assert_eq!(
            s.empty_targets(FolderRole::Trash, None),
            vec![
                ("a".to_string(), "Trash".to_string()),
                ("b".to_string(), "[Gmail]/Trash".to_string())
            ]
        );
        assert_eq!(
            s.empty_targets(FolderRole::Trash, Some("b")),
            vec![("b".to_string(), "[Gmail]/Trash".to_string())]
        );
    }

    #[test]
    fn a_folder_the_account_lacks_is_emptied_locally_only() {
        // Account b has a conversation in Junk (named by its cached message) but no
        // mailbox with the Junk role: no server target, and it is reported.
        let mut s = store();
        assert!(s.empty_targets(FolderRole::Junk, None).is_empty());
        assert_eq!(s.accounts_without_folder(FolderRole::Junk, None), vec!["b".to_string()]);
        assert!(s.accounts_without_folder(FolderRole::Trash, None).is_empty());
        s.mailboxes.push(mailbox("b", "Spam", Some(FolderRole::Junk)));
        assert_eq!(
            s.empty_targets(FolderRole::Junk, None),
            vec![("b".to_string(), "Spam".to_string())]
        );
        assert!(s.accounts_without_folder(FolderRole::Junk, None).is_empty());
        // An account with no Trash-role mailbox at all.
        s.mailboxes.retain(|m| m.account_id != "a" || m.role != Some(FolderRole::Trash));
        assert_eq!(
            s.empty_targets(FolderRole::Trash, None),
            vec![("b".to_string(), "[Gmail]/Trash".to_string())]
        );
        assert_eq!(s.accounts_without_folder(FolderRole::Trash, None), vec!["a".to_string()]);
    }

    #[test]
    fn only_trash_and_junk_have_targets() {
        let mut s = store();
        s.mailboxes.push(mailbox("a", "INBOX", Some(FolderRole::Inbox)));
        assert!(s.empty_targets(FolderRole::Inbox, None).is_empty());
        assert!(s.empty_targets(FolderRole::Archive, None).is_empty());
    }

    #[test]
    fn a_message_deleted_from_the_inbox_never_targets_the_inbox() {
        // Deleting moves the copy's role to Trash at once but leaves its recorded
        // mailbox (INBOX) until the store is reloaded.
        let mut s = store();
        s.mailboxes.push(mailbox("a", "INBOX", Some(FolderRole::Inbox)));
        assert!(s.delete_thread("a::2", &FolderSelection::Role(FolderRole::Inbox)));
        let moved = &s.threads[1].messages[0];
        assert!(moved.in_role(FolderRole::Trash));
        assert_eq!(
            moved.copies[0].imap_mailbox.as_deref(),
            Some("INBOX"),
            "the recorded mailbox lags the move"
        );
        assert_eq!(s.count_threads_in(FolderRole::Trash, Some("a")), 2);
        assert_eq!(
            s.empty_targets(FolderRole::Trash, Some("a")),
            vec![("a".to_string(), "Trash".to_string())]
        );
        assert_eq!(
            s.empty_targets(FolderRole::Trash, None),
            vec![
                ("a".to_string(), "Trash".to_string()),
                ("b".to_string(), "[Gmail]/Trash".to_string())
            ]
        );
        // In the open store it is gone with the rest of Trash.
        assert_eq!(s.empty_role(FolderRole::Trash, Some("a")), 2);
        assert!(s.threads.iter().all(|t| t.account_id != "a"));
    }

    #[test]
    fn the_inbox_is_never_emptiable() {
        assert!(!is_emptiable_mailbox("INBOX"));
        assert!(!is_emptiable_mailbox("inbox"));
        assert!(!is_emptiable_mailbox(" Inbox "));
        assert!(!is_emptiable_mailbox(""));
        assert!(is_emptiable_mailbox("Trash"));
        assert!(is_emptiable_mailbox("INBOX/Trash"));
        assert!(is_emptiable_role(FolderRole::Trash) && is_emptiable_role(FolderRole::Junk));
        assert!(!is_emptiable_role(FolderRole::Inbox) && !is_emptiable_role(FolderRole::Archive));
    }

    #[test]
    fn the_queue_refuses_to_empty_the_inbox() {
        use crate::ImapCommand;
        let t = temp_db();
        for name in ["INBOX", "inbox", "Inbox"] {
            let cmd = ImapCommand::EmptyMailbox { mailbox: name.into() };
            assert!(t.db.enqueue_op("a", &cmd).is_err(), "{name}");
        }
        assert_eq!(t.db.pending_op_count("a").unwrap(), 0);
        let ok = ImapCommand::EmptyMailbox { mailbox: "Trash".into() };
        t.db.enqueue_op("a", &ok).unwrap();
        assert_eq!(t.db.pending_op_count("a").unwrap(), 1);
    }

    #[test]
    fn the_worker_check_accepts_only_the_trash_or_junk_the_cache_knows() {
        let t = temp_db();
        t.db.add_mailbox(&mailbox("a", "INBOX", Some(FolderRole::Inbox))).unwrap();
        t.db.add_mailbox(&mailbox("a", "Trash", Some(FolderRole::Trash))).unwrap();
        t.db.add_mailbox(&mailbox("a", "Spam", Some(FolderRole::Junk))).unwrap();
        t.db.add_mailbox(&mailbox("a", "Projects", None)).unwrap();
        assert!(t.db.mailbox_is_emptiable("a", "Trash").unwrap());
        assert!(t.db.mailbox_is_emptiable("a", "Spam").unwrap());
        assert!(!t.db.mailbox_is_emptiable("a", "INBOX").unwrap());
        assert!(!t.db.mailbox_is_emptiable("a", "inbox").unwrap());
        assert!(!t.db.mailbox_is_emptiable("a", "Projects").unwrap());
        assert!(!t.db.mailbox_is_emptiable("a", "Unknown").unwrap());
        assert!(!t.db.mailbox_is_emptiable("b", "Trash").unwrap());
        // Even a cache entry that wrongly gives INBOX the Trash role is refused.
        t.db.add_mailbox(&mailbox("c", "INBOX", Some(FolderRole::Trash))).unwrap();
        assert!(!t.db.mailbox_is_emptiable("c", "INBOX").unwrap());
    }

    #[test]
    fn emptying_a_role_drops_only_that_accounts_conversations() {
        let mut s = store();
        assert_eq!(s.empty_role(FolderRole::Trash, Some("a")), 1);
        let ids: Vec<&str> = s.threads.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["a::2", "b::1", "b::2"]);
        assert_eq!(s.empty_role(FolderRole::Trash, None), 1);
        assert_eq!(s.empty_role(FolderRole::Junk, None), 1);
        let ids: Vec<&str> = s.threads.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["a::2"]);
    }

    #[test]
    fn emptying_the_local_role_takes_rows_moved_there_but_keeps_the_inbox() {
        let mut t = temp_db();
        for uid in 1..=3 {
            insert_msg(&mut t.db, "a", "Trash", uid, false, false);
        }
        // Two Inbox messages; one was deleted, its move to Trash not yet sent.
        insert_msg(&mut t.db, "a", "INBOX", 1, false, false);
        insert_msg(&mut t.db, "a", "INBOX", 2, false, false);
        insert_msg(&mut t.db, "b", "Trash", 1, false, false);
        t.db.conn
            .execute_batch(
                "UPDATE messages SET folder = 'trash' WHERE imap_mailbox = 'Trash';
                 UPDATE messages SET folder = 'trash' WHERE imap_mailbox = 'INBOX' AND imap_uid = 2;",
            )
            .unwrap();
        assert_eq!(t.db.empty_local_role("a", FolderRole::Trash).unwrap(), 4);
        assert!(t.db.local_uids("a", "Trash").unwrap().is_empty());
        assert_eq!(t.db.local_uids("a", "INBOX").unwrap(), vec![1]);
        assert_eq!(t.db.local_uids("b", "Trash").unwrap(), vec![1]);
        assert!(t.db.empty_local_role("a", FolderRole::Inbox).is_err());
        assert_eq!(t.db.local_uids("a", "INBOX").unwrap(), vec![1]);
    }
}
