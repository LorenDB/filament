use crate::mime::{ParsedAttachment, ParsedEmail, normalize_msg_id};
use crate::model::{
    Address, Attachment, BodyBlock, FolderRole, FolderSelection, MailboxInfo, Message, MessageCopy,
    Thread, copies_to_move, format_list_timestamp, format_message_timestamp,
};
use crate::search_query::{IndexHits, SearchQuery};
use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct MailDb {
    pub(crate) conn: Connection,
}

impl MailDb {
    pub fn db_path() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("filamentmail/mail.db");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home).join(".local/share/filamentmail/mail.db");
        }
        PathBuf::from("filamentmail.db")
    }

    pub fn open_default() -> anyhow::Result<Self> {
        Self::open(&Self::db_path())
    }

    /// Opens an existing cache for reading only: no migrations, no schema
    /// setup, and SQLite refuses every write. For tools that inspect the
    /// cache while the app may be running (`filament-mcp`, bug reports).
    /// Fails unless the cache is at exactly this build's schema version.
    ///
    /// The cache may sit in a folder this process can only read, such as
    /// Filament Mail's Flatpak data mounted read-only into Filament MCP's
    /// sandbox. While the app runs, SQLite reads it through the app's `-wal`
    /// and `-shm` files. Once the app has closed it and removed them, SQLite
    /// would have to create `-shm` and cannot, so the cache is read as
    /// immutable instead: with no `-wal` file, every change is in the main file.
    pub fn open_read_only(path: &Path) -> anyhow::Result<Self> {
        if !path.is_file() {
            anyhow::bail!("no mail cache at {}", path.display());
        }
        let (db, found) = match Self::connect_read_only(path, false) {
            Ok(opened) => opened,
            Err(err) => {
                let mut wal = path.as_os_str().to_owned();
                wal.push("-wal");
                if Path::new(&wal).exists() {
                    return Err(err);
                }
                Self::connect_read_only(path, true).map_err(|_| err)?
            }
        };
        let expected = latest_schema_version();
        if found < expected {
            anyhow::bail!(
                "the mail cache is at schema version {found} and this build reads {expected}; \
                 open Filament Mail once so it can update the cache"
            );
        }
        if found > expected {
            anyhow::bail!(
                "the mail cache is at schema version {found}, newer than this build ({expected}); \
                 rebuild from the same source as the app"
            );
        }
        Ok(db)
    }

    /// A read-only connection to `path` and the cache's schema version, read
    /// to prove the connection works. `immutable` skips locking and the WAL.
    fn connect_read_only(path: &Path, immutable: bool) -> anyhow::Result<(Self, i32)> {
        use rusqlite::OpenFlags;
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = if immutable {
            let path = path
                .to_str()
                .context("the mail cache's path is not valid UTF-8")?;
            // SQLite URIs decode %HH and stop the path at `?` or `#`.
            let path = path.replace('%', "%25").replace('?', "%3f").replace('#', "%23");
            Connection::open_with_flags(
                format!("file:{path}?immutable=1"),
                flags | OpenFlags::SQLITE_OPEN_URI,
            )
        } else {
            Connection::open_with_flags(path, flags)
        }
        .with_context(|| format!("opening {} read-only", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "query_only", true)?;
        let db = Self { conn };
        let version = db
            .schema_version()
            .with_context(|| format!("reading {}", path.display()))?;
        Ok((db, version))
    }

    /// A cache that lives in memory only, for the sample inbox: nothing it holds
    /// is written anywhere.
    pub fn open_in_memory() -> anyhow::Result<Self> {
        let db = Self {
            conn: Connection::open_in_memory()?,
        };
        db.init_schema(&mut |_, _| {})?;
        db.init_sync_state_schema()?;
        Ok(db)
    }

    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Self::open_with_progress(path, &mut |_, _| {})
    }

    /// [`Self::open`], calling `progress(step, steps)` before each migration it
    /// runs (1-based, `steps` of them). Refuses with [`NewerCache`], before
    /// writing anything, a cache a newer build has migrated past this one.
    pub fn open_with_progress(
        path: &Path,
        progress: &mut dyn FnMut(usize, usize),
    ) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        // Syncs, the IMAP worker, scrollback and the UI each hold a connection;
        // wait out another writer instead of failing with "database is locked".
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let db = Self { conn };
        let found = db.schema_version()?;
        let supported = latest_schema_version();
        if found > supported {
            return Err(NewerCache { found, supported }.into());
        }
        db.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )?;
        db.init_schema(progress)?;
        db.init_sync_state_schema()?;
        Ok(db)
    }

    /// Creates the base (version 0) schema, then applies [`MIGRATIONS`].
    fn init_schema(&self, progress: &mut dyn FnMut(usize, usize)) -> anyhow::Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                folder TEXT NOT NULL,
                imap_mailbox TEXT NOT NULL,
                imap_uid INTEGER NOT NULL,
                message_id TEXT,
                in_reply_to TEXT,
                references_hdr TEXT,
                thread_key TEXT NOT NULL,
                subject TEXT NOT NULL,
                snippet TEXT NOT NULL,
                from_json TEXT NOT NULL,
                to_json TEXT NOT NULL,
                cc_json TEXT NOT NULL,
                timestamp TEXT NOT NULL,
                sort_epoch INTEGER NOT NULL,
                unread INTEGER NOT NULL,
                flagged INTEGER NOT NULL,
                body_blocks_json TEXT NOT NULL,
                raw_html TEXT,
                has_remote_images INTEGER NOT NULL,
                attachments_json TEXT NOT NULL,
                UNIQUE(account_id, imap_mailbox, imap_uid)
            );

            CREATE INDEX IF NOT EXISTS idx_messages_account_folder
                ON messages(account_id, folder, sort_epoch DESC);

            CREATE INDEX IF NOT EXISTS idx_messages_thread
                ON messages(account_id, thread_key, sort_epoch ASC);

            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                msg_id UNINDEXED,
                thread_id UNINDEXED,
                subject,
                sender,
                body_text
            );

            CREATE TABLE IF NOT EXISTS mailboxes (
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                delimiter TEXT,
                role TEXT,
                PRIMARY KEY(account_id, name)
            );",
        )?;
        self.run_migrations(progress)
    }

    /// Applies every migration newer than `PRAGMA user_version`, each in its
    /// own transaction (a failed step leaves the DB at the previous version).
    /// Each takes the write lock first and reads the version again under it, so
    /// two connections opening at once never run the same step twice.
    fn run_migrations(&self, progress: &mut dyn FnMut(usize, usize)) -> anyhow::Result<()> {
        let current = self.schema_version()?;
        let pending: Vec<_> = MIGRATIONS.iter().filter(|m| m.0 > current).collect();
        for (done, &&(version, name, step)) in pending.iter().enumerate() {
            progress(done + 1, pending.len());
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            let now: i32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            if now >= version {
                continue;
            }
            step(&tx).with_context(|| format!("schema migration {version} ({name})"))?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn schema_version(&self) -> anyhow::Result<i32> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    pub fn highest_uid(&self, account_id: &str, imap_mailbox: &str) -> anyhow::Result<Option<u32>> {
        let max_uid: Option<i64> = self
            .conn
            .query_row(
                "SELECT MAX(imap_uid) FROM messages WHERE account_id = ?1 AND imap_mailbox = ?2",
                params![account_id, imap_mailbox],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(max_uid.and_then(|u| u32::try_from(u).ok()))
    }

    /// Stores a parsed message, assigning it to a thread by Message-ID /
    /// References / In-Reply-To (see [`assign_thread_key`]). Re-upserting an
    /// existing row keeps its thread.
    pub fn upsert_parsed_email(&mut self, email: &ParsedEmail) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        let existing_key: Option<String> = tx
            .query_row(
                "SELECT thread_key FROM messages WHERE id = ?1",
                params![email.id],
                |row| row.get(0),
            )
            .optional()?;
        let thread_key = match existing_key {
            Some(key) => key,
            None => assign_thread_key(&tx, email)?,
        };
        write_message_row(&tx, email, &thread_key)?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_threads(&self) -> anyhow::Result<Vec<Thread>> {
        self.load_threads_at(&jiff::Zoned::now())
    }

    /// Loads every thread, deduplicating copies of a message (same
    /// Message-ID) and formatting timestamps relative to `now`.
    pub(crate) fn load_threads_at(&self, now: &jiff::Zoned) -> anyhow::Result<Vec<Thread>> {
        let mut stmt = self.conn.prepare(
            "SELECT
                id, account_id, folder, imap_mailbox, imap_uid, message_id,
                in_reply_to, references_hdr, thread_key, subject, snippet,
                from_json, to_json, cc_json, reply_to_json,
                timestamp, sort_epoch, unread, flagged,
                body_blocks_json, raw_html, has_remote_images, attachments_json, bcc_json,
                unsubscribe_json, delivered_to
             FROM messages
             ORDER BY sort_epoch ASC, imap_uid ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let imap_mailbox: String = row.get(3)?;
            let folder = FolderRole::from_db_str(&row.get::<_, String>(2)?)
                .resolved((!imap_mailbox.is_empty()).then_some(imap_mailbox.as_str()));
            Ok(StoredRow {
                id: row.get(0)?,
                account_id: row.get(1)?,
                folder,
                imap_mailbox,
                imap_uid: row.get(4)?,
                message_id: row.get(5)?,
                in_reply_to: row.get(6)?,
                references_hdr: row.get(7)?,
                thread_key: row.get(8)?,
                subject: row.get(9)?,
                snippet: row.get(10)?,
                from_json: row.get(11)?,
                to_json: row.get(12)?,
                cc_json: row.get(13)?,
                reply_to_json: row.get(14)?,
                timestamp: row.get(15)?,
                sort_epoch: row.get(16)?,
                unread: row.get::<_, i64>(17)? != 0,
                flagged: row.get::<_, i64>(18)? != 0,
                blocks_json: row.get(19)?,
                raw_html: row.get(20)?,
                has_remote_images: row.get::<_, i64>(21)? != 0,
                att_json: row.get(22)?,
                bcc_json: row.get(23)?,
                unsubscribe_json: row.get(24)?,
                delivered_to: row.get(25)?,
            })
        })?;

        let mut grouped: BTreeMap<String, Vec<StoredRow>> = BTreeMap::new();
        for row in rows {
            let row = row?;
            grouped
                .entry(format!("{}::{}", row.account_id, row.thread_key))
                .or_default()
                .push(row);
        }

        let mut threads: Vec<Thread> = grouped
            .into_iter()
            .map(|(thread_id, rows)| build_thread(thread_id, rows, now))
            .collect();
        threads.sort_by(|a, b| {
            let latest = |t: &Thread| t.messages.last().map(|m| m.sort_epoch).unwrap_or(0);
            latest(b).cmp(&latest(a))
        });
        Ok(threads)
    }

    /// Threads with a message that has every word of `query` (its text terms; the
    /// other operators are not checked here).
    pub fn search_fts_thread_ids(&self, query: &str) -> anyhow::Result<HashSet<String>> {
        let Some(fts_expr) = SearchQuery::parse_now(query).fts_include() else {
            return Ok(HashSet::new());
        };
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT thread_id FROM messages_fts WHERE messages_fts MATCH ?1")?;
        let rows = stmt.query_map(params![fts_expr], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Rows the full-text index matches for the text terms of `query`: those with
    /// every term that is not negated, and those with any negated one.
    pub fn search_index(&self, query: &SearchQuery) -> anyhow::Result<IndexHits> {
        let rows = |expr: String| -> anyhow::Result<HashSet<String>> {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT msg_id FROM messages_fts WHERE messages_fts MATCH ?1")?;
            let ids = stmt.query_map(params![expr], |row| row.get::<_, String>(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        };
        Ok(IndexHits {
            include: query.fts_include().map(rows).transpose()?,
            exclude: query
                .fts_exclude()
                .map(rows)
                .transpose()?
                .unwrap_or_default(),
        })
    }

    /// Threads holding the cached copies of `uids` in `mailbox`. Server search
    /// hits become list rows this way.
    pub fn thread_ids_for_uids(
        &self,
        account_id: &str,
        mailbox: &str,
        uids: &[u32],
    ) -> anyhow::Result<HashSet<String>> {
        let mut hits = HashSet::new();
        for chunk in uids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut stmt = self.conn.prepare(&format!(
                "SELECT DISTINCT thread_key FROM messages
                 WHERE account_id = ? AND imap_mailbox = ? AND imap_uid IN ({placeholders})"
            ))?;
            let mut values: Vec<rusqlite::types::Value> = vec![
                account_id.to_string().into(),
                mailbox.to_string().into(),
            ];
            values.extend(chunk.iter().map(|&u| rusqlite::types::Value::from(i64::from(u))));
            let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
                row.get::<_, String>(0)
            })?;
            for key in rows {
                hits.insert(format!("{account_id}::{}", key?));
            }
        }
        Ok(hits)
    }

    /// Sets unread/flagged on every message of the thread and returns the
    /// IMAP refs of all its copies.
    pub fn update_thread_flags(
        &self,
        thread_id: &str,
        unread: bool,
        flagged: bool,
    ) -> anyhow::Result<Vec<(String, String, u32)>> {
        let Some((account_id, thread_key)) = thread_id.split_once("::") else {
            return Ok(Vec::new());
        };
        self.conn.execute(
            "UPDATE messages SET unread = ?1, flagged = ?2
             WHERE account_id = ?3 AND thread_key = ?4",
            params![unread as i64, flagged as i64, account_id, thread_key],
        )?;
        let copies = self.thread_copies(account_id, thread_key)?;
        Ok(copies
            .iter()
            .flat_map(|group| group.iter())
            .filter_map(|copy| imap_ref(account_id, copy))
            .collect())
    }

    /// Marks every message of these threads read, leaving flags alone. Returns
    /// the IMAP refs of the copies that were unread.
    pub fn mark_threads_read(
        &self,
        thread_ids: &[String],
    ) -> anyhow::Result<Vec<(String, String, u32)>> {
        let mut refs = Vec::new();
        let mut select = self.conn.prepare(
            "SELECT imap_mailbox, imap_uid FROM messages
             WHERE account_id = ?1 AND thread_key = ?2 AND unread = 1",
        )?;
        for thread_id in thread_ids {
            let Some((account_id, thread_key)) = thread_id.split_once("::") else {
                continue;
            };
            let rows = select.query_map(params![account_id, thread_key], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (mailbox, uid) = row?;
                if let (false, Ok(uid @ 1..)) = (mailbox.is_empty(), u32::try_from(uid)) {
                    refs.push((account_id.to_string(), mailbox, uid));
                }
            }
            self.conn.execute(
                "UPDATE messages SET unread = 0
                 WHERE account_id = ?1 AND thread_key = ?2 AND unread = 1",
                params![account_id, thread_key],
            )?;
        }
        Ok(refs)
    }

    /// Marks every cached message in `mailbox` read. Returns how many changed.
    pub fn mark_mailbox_read(&self, account_id: &str, mailbox: &str) -> anyhow::Result<usize> {
        Ok(self.conn.execute(
            "UPDATE messages SET unread = 0
             WHERE account_id = ?1 AND imap_mailbox = ?2 AND unread = 1",
            params![account_id, mailbox],
        )?)
    }

    /// Moves (or, from Trash, permanently deletes) the messages of a thread
    /// that are in `source`, the folder being viewed, leaving the thread's
    /// other messages alone. Returns the IMAP refs of the copies that moved.
    pub fn move_thread_folder(
        &self,
        thread_id: &str,
        source: &FolderSelection,
        target: FolderRole,
        permanently_delete_from_trash: bool,
    ) -> anyhow::Result<Vec<(String, String, u32)>> {
        let Some((account_id, thread_key)) = thread_id.split_once("::") else {
            return Ok(Vec::new());
        };
        let mut refs = Vec::new();
        let mut move_rows: Vec<String> = Vec::new();
        let mut read_rows: Vec<String> = Vec::new();
        let mut delete_rows: Vec<String> = Vec::new();
        for copies in self.thread_copies(account_id, thread_key)? {
            let selected = copies_to_move(&copies, source, target);
            if selected.is_empty() {
                continue;
            }
            refs.extend(selected.iter().filter_map(|&i| imap_ref(account_id, &copies[i])));
            if permanently_delete_from_trash {
                // Drop every local copy so stale All-Mail rows don't resurface.
                delete_rows.extend(copies.iter().map(|c| c.row_id.clone()));
            } else {
                move_rows.extend(selected.iter().map(|&i| copies[i].row_id.clone()));
                // Moved messages are marked read, on every copy.
                read_rows.extend(copies.iter().map(|c| c.row_id.clone()));
            }
        }

        let tx = self.conn.unchecked_transaction()?;
        for row_id in &move_rows {
            tx.execute(
                "UPDATE messages SET folder = ?1 WHERE id = ?2",
                params![target.as_db_str(), row_id],
            )?;
        }
        for row_id in &read_rows {
            tx.execute("UPDATE messages SET unread = 0 WHERE id = ?1", params![row_id])?;
        }
        for row_id in &delete_rows {
            delete_message_row(&tx, row_id)?;
        }
        tx.commit()?;
        Ok(refs)
    }

    /// The server copies of `thread_id` that a move out of `source` acts on, as
    /// `(account, mailbox, uid)`, without changing the cache.
    pub fn thread_move_refs(
        &self,
        thread_id: &str,
        source: &FolderSelection,
    ) -> anyhow::Result<Vec<(String, String, u32)>> {
        let Some((account_id, thread_key)) = thread_id.split_once("::") else {
            return Ok(Vec::new());
        };
        let mut refs = Vec::new();
        for copies in self.thread_copies(account_id, thread_key)? {
            for i in copies_to_move(&copies, source, FolderRole::Custom) {
                refs.extend(imap_ref(account_id, &copies[i]));
            }
        }
        Ok(refs)
    }

    /// The folder and unread state of every cached row of a thread, so a move
    /// (which also marks the messages read) can be put back by
    /// [`Self::restore_row_states`].
    pub fn thread_row_states(&self, thread_id: &str) -> anyhow::Result<Vec<RowState>> {
        let Some((account_id, thread_key)) = thread_id.split_once("::") else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            "SELECT id, folder, unread FROM messages WHERE account_id = ?1 AND thread_key = ?2",
        )?;
        let rows = stmt.query_map(params![account_id, thread_key], |row| {
            let folder: String = row.get(1)?;
            Ok(RowState {
                row_id: row.get(0)?,
                folder: FolderRole::from_db_str(&folder),
                unread: row.get::<_, i64>(2)? != 0,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Puts rows back as [`Self::thread_row_states`] found them. Rows that no
    /// longer exist are skipped.
    pub fn restore_row_states(&self, states: &[RowState]) -> anyhow::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for state in states {
            tx.execute(
                "UPDATE messages SET folder = ?1, unread = ?2 WHERE id = ?3",
                params![state.folder.as_db_str(), i64::from(state.unread), state.row_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records a mailbox the server just created. A no-op when it is known.
    pub fn add_mailbox(&self, mailbox: &MailboxInfo) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO mailboxes (account_id, name, delimiter, role)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                mailbox.account_id,
                mailbox.name,
                mailbox.delimiter,
                mailbox.role.map(|r| r.as_db_str()),
            ],
        )?;
        Ok(())
    }

    /// Renames a mailbox and its sub-mailboxes (the server renames them with
    /// it), keeping their cached messages and sync state.
    pub fn rename_mailbox(
        &mut self,
        account_id: &str,
        old_name: &str,
        new_name: &str,
        delimiter: Option<&str>,
    ) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        for name in mailbox_family(&tx, account_id, old_name, delimiter)? {
            let renamed = format!("{new_name}{}", &name[old_name.len()..]);
            tx.execute(
                "UPDATE mailboxes SET name = ?1 WHERE account_id = ?2 AND name = ?3",
                params![renamed, account_id, name],
            )?;
            tx.execute(
                "UPDATE messages SET imap_mailbox = ?1 WHERE account_id = ?2 AND imap_mailbox = ?3",
                params![renamed, account_id, name],
            )?;
            tx.execute(
                "UPDATE mailbox_sync_state SET mailbox = ?1 WHERE account_id = ?2 AND mailbox = ?3",
                params![renamed, account_id, name],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets a deleted mailbox, its sub-mailboxes and every message cached
    /// from them.
    pub fn remove_mailbox(
        &mut self,
        account_id: &str,
        name: &str,
        delimiter: Option<&str>,
    ) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        for mailbox in mailbox_family(&tx, account_id, name, delimiter)? {
            let ids: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT id FROM messages WHERE account_id = ?1 AND imap_mailbox = ?2",
                )?;
                stmt.query_map(params![account_id, mailbox], |row| row.get(0))?
                    .collect::<Result<_, _>>()?
            };
            for id in ids {
                delete_message_row(&tx, &id)?;
            }
            tx.execute(
                "DELETE FROM mailboxes WHERE account_id = ?1 AND name = ?2",
                params![account_id, mailbox],
            )?;
            tx.execute(
                "DELETE FROM mailbox_sync_state WHERE account_id = ?1 AND mailbox = ?2",
                params![account_id, mailbox],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Copies of each logical message (grouped by Message-ID) in a thread.
    fn thread_copies(
        &self,
        account_id: &str,
        thread_key: &str,
    ) -> anyhow::Result<Vec<Vec<MessageCopy>>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, message_id, folder, imap_mailbox, imap_uid FROM messages
             WHERE account_id = ?1 AND thread_key = ?2
             ORDER BY sort_epoch ASC, imap_uid ASC",
        )?;
        let rows = stmt.query_map(params![account_id, thread_key], |row| {
            let message_id: Option<String> = row.get(1)?;
            let folder: String = row.get(2)?;
            let mailbox: String = row.get(3)?;
            let uid: i64 = row.get(4)?;
            Ok((
                message_id,
                MessageCopy {
                    row_id: row.get(0)?,
                    folder: FolderRole::from_db_str(&folder),
                    imap_mailbox: Some(mailbox).filter(|m| !m.is_empty()),
                    imap_uid: u32::try_from(uid).ok().filter(|&u| u > 0),
                },
            ))
        })?;
        let mut groups: Vec<Vec<MessageCopy>> = Vec::new();
        let mut by_mid: HashMap<String, usize> = HashMap::new();
        for row in rows {
            let (message_id, copy) = row?;
            match message_id {
                Some(mid) => match by_mid.get(&mid) {
                    Some(&idx) => groups[idx].push(copy),
                    None => {
                        by_mid.insert(mid, groups.len());
                        groups.push(vec![copy]);
                    }
                },
                None => groups.push(vec![copy]),
            }
        }
        Ok(groups)
    }

    /// Loads raw bytes for a specific attachment part of `message_id`.
    /// When `part_index` is given, looks up that exact `attachment_parts.part_index`
    /// first so duplicate filenames (or an attachment sharing a name with a `cid:`
    /// inline image) resolve to the right part.
    fn load_attachment_part_data(
        &self,
        message_id: &str,
        part_index: Option<usize>,
        filename: &str,
    ) -> anyhow::Result<Vec<u8>> {
        if let Some(idx) = part_index
            && let Some(bytes) = self
                .conn
                .query_row(
                    "SELECT data FROM attachment_parts WHERE message_id = ?1 AND part_index = ?2",
                    params![message_id, idx as i64],
                    |row| row.get::<_, Vec<u8>>(0),
                )
                .optional()?
        {
            return Ok(bytes);
        }
        match self
            .conn
            .query_row(
                "SELECT data FROM attachment_parts WHERE message_id = ?1 AND filename = ?2
                 ORDER BY inline ASC, part_index ASC LIMIT 1",
                params![message_id, filename],
                |row| row.get(0),
            )
            .optional()?
        {
            Some(bytes) => Ok(bytes),
            None => self
                .load_attachment_bytes(message_id, filename)?
                .map(|(_, bytes)| bytes)
                .with_context(|| format!("attachment {filename} not found")),
        }
    }

    /// Looks up one attachment part by its exact `part_index`, returning
    /// `(filename, mime_type, bytes)`.
    pub fn load_attachment_by_index(
        &self,
        message_id: &str,
        part_index: usize,
    ) -> anyhow::Result<Option<(String, String, Vec<u8>)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT filename, mime_type, data FROM attachment_parts
                 WHERE message_id = ?1 AND part_index = ?2",
                params![message_id, part_index as i64],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?)
    }

    /// Writes an attachment into the user's download directory (XDG download
    /// dir, else `$HOME/Downloads`) without overwriting existing files: a
    /// clash becomes "name (1).ext", "name (2).ext", ...
    pub fn save_attachment_to_downloads(
        &self,
        message_id: &str,
        filename: &str,
    ) -> anyhow::Result<PathBuf> {
        self.save_attachment_part_to_downloads(message_id, None, filename)
    }

    /// Like [`Self::save_attachment_to_downloads`], addressing a specific
    /// `part_index` when known.
    pub fn save_attachment_part_to_downloads(
        &self,
        message_id: &str,
        part_index: Option<usize>,
        filename: &str,
    ) -> anyhow::Result<PathBuf> {
        let bytes = self.load_attachment_part_data(message_id, part_index, filename)?;
        let downloads = download_dir();
        std::fs::create_dir_all(&downloads)?;
        write_new_file(&downloads, &sanitize_filename(filename), &bytes)
    }

    /// Writes an attachment part directly to the user-chosen path `dest`.
    pub fn save_attachment_part_to_path(
        &self,
        message_id: &str,
        part_index: Option<usize>,
        filename: &str,
        dest: &Path,
    ) -> anyhow::Result<PathBuf> {
        let bytes = self.load_attachment_part_data(message_id, part_index, filename)?;
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dest, &bytes)?;
        Ok(dest.to_path_buf())
    }

    /// Writes every `(part_index, filename)` of `message_id` into the user's
    /// download directory without overwriting existing files.
    pub fn save_all_attachments_to_downloads(
        &self,
        message_id: &str,
        parts: &[(usize, &str)],
    ) -> anyhow::Result<Vec<PathBuf>> {
        let downloads = download_dir();
        std::fs::create_dir_all(&downloads)?;
        let mut saved = Vec::with_capacity(parts.len());
        for &(part_index, filename) in parts {
            let bytes = self.load_attachment_part_data(message_id, Some(part_index), filename)?;
            saved.push(write_new_file(&downloads, &sanitize_filename(filename), &bytes)?);
        }
        Ok(saved)
    }

    /// Records a message we just sent so it shows up before the next sync.
    /// `message_id` is the real Message-ID the message was sent with, if known,
    /// so the synced Sent copy is deduplicated against this record later.
    #[allow(clippy::too_many_arguments)]
    pub fn record_local_sent(
        &mut self,
        account_id: &str,
        from: Address,
        to: Vec<Address>,
        subject: &str,
        body_text: &str,
        thread_key_override: Option<&str>,
        message_id: Option<&str>,
    ) -> anyhow::Result<String> {
        self.record_local_sent_with_attachments(
            account_id,
            from,
            to,
            subject,
            body_text,
            thread_key_override,
            message_id,
            Vec::new(),
        )
    }

    /// Like [`Self::record_local_sent`], also storing sent attachments in
    /// `attachment_parts` so they appear and open immediately before the next sync.
    #[allow(clippy::too_many_arguments)]
    pub fn record_local_sent_with_attachments(
        &mut self,
        account_id: &str,
        from: Address,
        to: Vec<Address>,
        subject: &str,
        body_text: &str,
        thread_key_override: Option<&str>,
        message_id: Option<&str>,
        attachments: Vec<ParsedAttachment>,
    ) -> anyhow::Result<String> {
        let id = self.unique_local_id("local", account_id)?;
        let snippet = local_message_snippet(body_text, &attachments);
        let body_blocks = if body_text.trim().is_empty() && !attachments.is_empty() {
            Vec::new()
        } else {
            crate::mime::text_to_body_blocks(body_text)
        };
        let email = ParsedEmail {
            id: id.clone(),
            account_id: account_id.to_string(),
            folder: FolderRole::Sent,
            imap_mailbox: String::new(),
            imap_uid: 0,
            message_id: message_id.and_then(normalize_msg_id),
            in_reply_to: None,
            references: Vec::new(),
            thread_key: format!("subj:{}", crate::mime::normalize_subject(subject)),
            subject: subject.to_string(),
            snippet,
            from,
            to,
            cc: Vec::new(),
            bcc: Vec::new(),
            reply_to: Vec::new(),
            timestamp: "just now".to_string(),
            sort_epoch: now_epoch_secs(),
            unread: false,
            flagged: false,
            body_blocks,
            raw_html: None,
            has_remote_images: false,
            attachments,
            unsubscribe: None,
            delivered_to: Vec::new(),
        };
        let tx = self.conn.transaction()?;
        let thread_key = match thread_key_override {
            Some(key) => key.to_string(),
            None => assign_thread_key(&tx, &email)?,
        };
        write_message_row(&tx, &email, &thread_key)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn record_local_draft(
        &mut self,
        account_id: &str,
        from: Address,
        to: Vec<Address>,
        cc: Vec<Address>,
        subject: &str,
        body_text: &str,
    ) -> anyhow::Result<String> {
        self.record_local_draft_with_attachments(
            account_id,
            from,
            to,
            cc,
            subject,
            body_text,
            Vec::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_local_draft_with_attachments(
        &mut self,
        account_id: &str,
        from: Address,
        to: Vec<Address>,
        cc: Vec<Address>,
        subject: &str,
        body_text: &str,
        attachments: Vec<ParsedAttachment>,
    ) -> anyhow::Result<String> {
        self.record_local_draft_content(
            account_id,
            crate::drafts::DraftContent {
                from,
                to,
                cc,
                bcc: Vec::new(),
                subject: subject.to_string(),
                body_text: body_text.to_string(),
                attachments,
                in_reply_to: None,
                references: Vec::new(),
            },
        )
    }

    /// Records `content` as a new local draft (Bcc and threading headers included)
    /// and returns its row id.
    pub fn record_local_draft_content(
        &mut self,
        account_id: &str,
        content: crate::drafts::DraftContent,
    ) -> anyhow::Result<String> {
        Ok(self.save_local_draft(account_id, None, content)?.id)
    }

    /// `{prefix}:{account}:{micros}-{seq}`, checked against existing rows, so
    /// two local records in the same second (or across restarts) never clash.
    pub(crate) fn unique_local_id(&self, prefix: &str, account_id: &str) -> anyhow::Result<String> {
        static LOCAL_SEQ: AtomicU64 = AtomicU64::new(0);
        let micros = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0);
        loop {
            let seq = LOCAL_SEQ.fetch_add(1, Ordering::Relaxed);
            let id = format!("{prefix}:{account_id}:{micros}-{seq}");
            let taken = self
                .conn
                .query_row("SELECT 1 FROM messages WHERE id = ?1", params![id], |_| Ok(()))
                .optional()?
                .is_some();
            if !taken {
                return Ok(id);
            }
        }
    }

    pub fn replace_account_mailboxes(
        &mut self,
        account_id: &str,
        mailboxes: &[MailboxInfo],
    ) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM mailboxes WHERE account_id = ?1",
            params![account_id],
        )?;
        for mb in mailboxes {
            tx.execute(
                "INSERT INTO mailboxes (account_id, name, delimiter, role)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    account_id,
                    mb.name,
                    mb.delimiter,
                    mb.role.map(|r| r.as_db_str()),
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_mailboxes(&self) -> anyhow::Result<Vec<MailboxInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, name, delimiter, role FROM mailboxes ORDER BY account_id, name",
        )?;
        let rows = stmt.query_map([], |row| {
            let account_id: String = row.get(0)?;
            let name: String = row.get(1)?;
            let delimiter: Option<String> = row.get(2)?;
            let role_s: Option<String> = row.get(3)?;
            let stored = role_s.as_deref().map(FolderRole::from_db_str);
            let role = match stored {
                Some(FolderRole::Custom) | None => {
                    FolderRole::classify(&name, delimiter.as_deref(), &[]).or(stored)
                }
                Some(role) => Some(role),
            };
            Ok(MailboxInfo {
                account_id,
                name,
                delimiter,
                role,
                unread_count: 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            let mb = r?;
            if FolderRole::is_hidden_mailbox(&mb.name, mb.delimiter.as_deref()) {
                continue;
            }
            out.push(mb);
        }
        Ok(out)
    }

    /// Looks up a part of `message_id` by `cid:` reference or filename:
    /// exact Content-ID first (ignoring `cid:` and `<>`), then exact
    /// filename, then a fuzzy match on the part before `@`.
    pub fn load_attachment_bytes(
        &self,
        message_id: &str,
        filename_or_cid: &str,
    ) -> anyhow::Result<Option<(String, Vec<u8>)>> {
        let raw = filename_or_cid.trim();
        let without_scheme = match raw.get(..4) {
            Some(scheme) if scheme.eq_ignore_ascii_case("cid:") => &raw[4..],
            _ => raw,
        };
        let cid = without_scheme
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .to_string();
        let decoded = percent_decode(&cid);

        let query_one = |sql: &str, key: &str| -> anyhow::Result<Option<(String, Vec<u8>)>> {
            Ok(self
                .conn
                .query_row(sql, params![message_id, key], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?)
        };
        const BY_CID: &str = "SELECT mime_type, data FROM attachment_parts
             WHERE message_id = ?1 AND content_id = ?2 ORDER BY part_index LIMIT 1";
        const BY_CID_NOCASE: &str = "SELECT mime_type, data FROM attachment_parts
             WHERE message_id = ?1 AND content_id = ?2 COLLATE NOCASE ORDER BY part_index LIMIT 1";
        const BY_NAME: &str = "SELECT mime_type, data FROM attachment_parts
             WHERE message_id = ?1 AND filename = ?2 ORDER BY part_index LIMIT 1";

        let mut keys: Vec<&str> = vec![cid.as_str()];
        if decoded != cid {
            keys.push(decoded.as_str());
        }
        for sql in [BY_CID, BY_CID_NOCASE] {
            for key in &keys {
                if !key.is_empty()
                    && let Some(hit) = query_one(sql, key)?
                {
                    return Ok(Some(hit));
                }
            }
        }
        for key in [raw, cid.as_str(), decoded.as_str()] {
            if !key.is_empty()
                && let Some(hit) = query_one(BY_NAME, key)?
            {
                return Ok(Some(hit));
            }
        }

        let cid_head = decoded.split('@').next().unwrap_or("").trim();
        if cid_head.is_empty() {
            return Ok(None);
        }
        let escaped: String = cid_head
            .chars()
            .flat_map(|c| match c {
                '%' | '_' | '\\' => vec!['\\', c],
                c => vec![c],
            })
            .collect();
        let like_pat = format!("%{escaped}%");
        query_one(
            "SELECT mime_type, data FROM attachment_parts
             WHERE message_id = ?1
               AND (filename LIKE ?2 ESCAPE '\\' OR content_id LIKE ?2 ESCAPE '\\')
             ORDER BY part_index LIMIT 1",
            &like_pat,
        )
    }

    pub fn load_all_attachments_for_message(
        &self,
        message_id: &str,
    ) -> anyhow::Result<Vec<(String, String, Vec<u8>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT filename, mime_type, data FROM attachment_parts
             WHERE message_id = ?1 ORDER BY part_index",
        )?;
        let rows = stmt.query_map(params![message_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn purge_account_data(&mut self, account_id: &str) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        let prefix = format!("{account_id}::%");
        tx.execute(
            "DELETE FROM messages_fts WHERE thread_id LIKE ?1",
            params![prefix],
        )?;
        tx.execute(
            "DELETE FROM attachment_parts WHERE message_id IN (SELECT id FROM messages WHERE account_id = ?1)",
            params![account_id],
        )?;
        tx.execute(
            "DELETE FROM message_refs WHERE account_id = ?1",
            params![account_id],
        )?;
        tx.execute(
            "DELETE FROM messages WHERE account_id = ?1",
            params![account_id],
        )?;
        tx.execute(
            "DELETE FROM mailboxes WHERE account_id = ?1",
            params![account_id],
        )?;
        tx.execute(
            "DELETE FROM mailbox_sync_state WHERE account_id = ?1",
            params![account_id],
        )?;
        tx.execute(
            "DELETE FROM pending_ops WHERE account_id = ?1",
            params![account_id],
        )?;
        tx.commit()?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Migrations

type Migration = fn(&Transaction<'_>) -> anyhow::Result<()>;

/// Ordered schema migrations; `PRAGMA user_version` holds the last applied
/// version. Steps must be additive and preserve existing data.
/// FTS5 MATCH expression for plain words (no operators): every word must match
/// as a prefix. `None` when no word has a letter or digit.
pub(crate) fn fts_match_expr(query: &str) -> Option<String> {
    SearchQuery::words_only(query).fts_include()
}

/// The `PRAGMA user_version` a cache has once every migration has run.
pub fn latest_schema_version() -> i32 {
    MIGRATIONS.last().map_or(0, |&(version, _, _)| version)
}

/// [`MailDb::open`] refused a cache a newer build has migrated: this one doesn't
/// know what changed, so it leaves the cache as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewerCache {
    /// The cache's schema version.
    pub found: i32,
    /// The newest this build knows.
    pub supported: i32,
}

impl std::fmt::Display for NewerCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the mail cache is at schema version {}, newer than this build reads ({})",
            self.found, self.supported
        )
    }
}

impl std::error::Error for NewerCache {}

const MIGRATIONS: &[(i32, &str, Migration)] = &[
    (1, "reply-to, full references and reference index", migrate_v1_headers),
    (2, "attachment parts keyed by part index, with content-id", migrate_v2_attachment_parts),
    (3, "re-key threads from Message-ID / References", migrate_v3_rekey_threads),
    (4, "messages in user folders are not archived", migrate_v4_custom_folders),
    (5, "bcc recipients and unsent quick-reply drafts", migrate_v5_bcc_reply_drafts),
    (6, "full-composer fields kept with a quick reply", migrate_v6_reply_compose),
    (7, "changes waiting for the server", crate::pending_ops::create_table),
    (8, "search recipients and attachment names", migrate_v8_search_recipients),
    (9, "list-unsubscribe headers and unsubscribed senders", migrate_v9_unsubscribe),
    (10, "outbox and snoozed conversations", migrate_v10_outbox_snooze),
    (11, "where each message was delivered", migrate_v11_delivered_to),
];

fn column_exists(tx: &Transaction<'_>, table: &str, column: &str) -> anyhow::Result<bool> {
    let mut stmt = tx.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn table_exists(tx: &Transaction<'_>, table: &str) -> anyhow::Result<bool> {
    Ok(tx
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![table],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Messages synced from user folders used to be stored with the `archive`
/// role, so the Archive view listed every filed message. Relabel the rows in
/// mailboxes that have no role on the server. Rows still waiting for a move
/// (role `archive` in INBOX, say) are left alone.
fn migrate_v4_custom_folders(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute(
        "UPDATE messages SET folder = 'custom'
         WHERE folder = 'archive'
           AND EXISTS (SELECT 1 FROM mailboxes mb
                       WHERE mb.account_id = messages.account_id
                         AND mb.name = messages.imap_mailbox
                         AND mb.role IS NULL)",
        [],
    )?;
    Ok(())
}

/// Drafts keep their Bcc recipients, and a reply typed in the reading pane is saved
/// per conversation so it survives closing the app.
fn migrate_v5_bcc_reply_drafts(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if !column_exists(tx, "messages", "bcc_json")? {
        tx.execute_batch("ALTER TABLE messages ADD COLUMN bcc_json TEXT NOT NULL DEFAULT '[]'")?;
    }
    // The text of a draft written here, exactly as typed (the body blocks reflow it).
    if !column_exists(tx, "messages", "draft_text")? {
        tx.execute_batch("ALTER TABLE messages ADD COLUMN draft_text TEXT")?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS reply_drafts (
            thread_id TEXT PRIMARY KEY,
            account_id TEXT NOT NULL,
            body TEXT NOT NULL,
            attachments_json TEXT NOT NULL,
            updated_epoch INTEGER NOT NULL
         );",
    )?;
    Ok(())
}

/// A reply opened in the full composer keeps its recipients, subject and quote
/// beside the text typed in the reply box.
fn migrate_v6_reply_compose(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if table_exists(tx, "reply_drafts")? && !column_exists(tx, "reply_drafts", "compose_json")? {
        tx.execute_batch("ALTER TABLE reply_drafts ADD COLUMN compose_json TEXT")?;
    }
    Ok(())
}

/// To, Cc and Bcc of the `messages` row `m` as the index keeps them:
/// `Name <address>`, comma-separated.
const RECIPIENTS_SQL: &str = "(SELECT group_concat(
        CASE WHEN coalesce(json_extract(a.value, '$.name'), '') <> ''
             THEN json_extract(a.value, '$.name') || ' <' || coalesce(json_extract(a.value, '$.email'), '') || '>'
             ELSE coalesce(json_extract(a.value, '$.email'), '') END, ', ')
     FROM (SELECT value FROM json_each(CASE WHEN json_valid(m.to_json) THEN m.to_json ELSE '[]' END)
           WHERE type = 'object'
           UNION ALL
           SELECT value FROM json_each(CASE WHEN json_valid(m.cc_json) THEN m.cc_json ELSE '[]' END)
           WHERE type = 'object'
           UNION ALL
           SELECT value FROM json_each(CASE WHEN json_valid(m.bcc_json) THEN m.bcc_json ELSE '[]' END)
           WHERE type = 'object') AS a)";

/// Attachment names of the `messages` row `m`, one per line.
const ATTACHMENTS_SQL: &str = "(SELECT group_concat(json_extract(value, '$.filename'), char(10))
     FROM json_each(CASE WHEN json_valid(m.attachments_json) THEN m.attachments_json ELSE '[]' END)
     WHERE type = 'object')";

/// Search finds mail by its recipients and attachment names: the full-text index
/// gains `recipients` (To, Cc and Bcc) and `attachments` columns. An FTS5 table
/// can't be altered, so the index is rebuilt in one pass from the old one's text
/// (whose bodies keep the attachment names older rows appended to them).
fn migrate_v8_search_recipients(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if column_exists(tx, "messages_fts", "recipients")? {
        return Ok(());
    }
    tx.execute_batch(&format!(
        "ALTER TABLE messages_fts RENAME TO messages_fts_v7;
         CREATE VIRTUAL TABLE messages_fts USING fts5(
            msg_id UNINDEXED,
            thread_id UNINDEXED,
            subject,
            sender,
            recipients,
            attachments,
            body_text
         );
         INSERT INTO messages_fts
            (msg_id, thread_id, subject, sender, recipients, attachments, body_text)
         SELECT f.msg_id, f.thread_id, f.subject, f.sender,
                {RECIPIENTS_SQL}, {ATTACHMENTS_SQL}, f.body_text
         FROM messages_fts_v7 AS f CROSS JOIN messages AS m ON m.id = f.msg_id;
         DROP TABLE messages_fts_v7;"
    ))?;
    Ok(())
}

/// Messages keep what their `List-Unsubscribe` headers offer (JSON, NULL for
/// none), and the senders the person unsubscribed from are remembered. Cached
/// messages have no such headers until their next sync reads them again: the
/// raw message is not kept to backfill from.
fn migrate_v9_unsubscribe(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if !column_exists(tx, "messages", "unsubscribe_json")? {
        tx.execute_batch("ALTER TABLE messages ADD COLUMN unsubscribe_json TEXT")?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS unsubscribed_senders (
            account_id TEXT NOT NULL,
            email TEXT NOT NULL,
            epoch INTEGER NOT NULL,
            PRIMARY KEY(account_id, email)
         );",
    )?;
    Ok(())
}

fn migrate_v10_outbox_snooze(tx: &Transaction<'_>) -> anyhow::Result<()> {
    crate::outbox::create_table(tx)?;
    crate::snooze::create_table(tx)
}

/// Messages keep the addresses their `Delivered-To`, `X-Original-To` and
/// `Envelope-To` headers name (a JSON list in header order, NULL for none), so a
/// reply to mail that reached an alias by Bcc, a list or a forward goes out from
/// that alias. Cached messages have none until a sync reads them again.
fn migrate_v11_delivered_to(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if !column_exists(tx, "messages", "delivered_to")? {
        tx.execute_batch("ALTER TABLE messages ADD COLUMN delivered_to TEXT")?;
    }
    Ok(())
}

fn migrate_v1_headers(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if !column_exists(tx, "messages", "reply_to_json")? {
        tx.execute_batch(
            "ALTER TABLE messages ADD COLUMN reply_to_json TEXT NOT NULL DEFAULT '[]'",
        )?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS message_refs (
            row_id TEXT NOT NULL,
            account_id TEXT NOT NULL,
            ref_id TEXT NOT NULL,
            PRIMARY KEY(row_id, ref_id)
         );
         CREATE INDEX IF NOT EXISTS idx_message_refs_ref ON message_refs(account_id, ref_id);
         CREATE INDEX IF NOT EXISTS idx_messages_message_id ON messages(account_id, message_id);",
    )?;
    // Index the references already stored (older rows kept only the first).
    let rows: Vec<(String, String, Option<String>, Option<String>)> = {
        let mut stmt =
            tx.prepare("SELECT id, account_id, in_reply_to, references_hdr FROM messages")?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<Result<_, _>>()?
    };
    for (row_id, account_id, in_reply_to, references_hdr) in rows {
        let refs = parse_references(references_hdr.as_deref());
        write_refs(tx, &row_id, &account_id, &link_ids(None, in_reply_to.as_deref(), &refs))?;
    }
    Ok(())
}

fn migrate_v2_attachment_parts(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS attachment_parts (
            message_id TEXT NOT NULL,
            part_index INTEGER NOT NULL,
            filename TEXT NOT NULL,
            mime_type TEXT NOT NULL,
            content_id TEXT,
            inline INTEGER NOT NULL DEFAULT 0,
            data BLOB NOT NULL,
            PRIMARY KEY(message_id, part_index)
         );
         CREATE INDEX IF NOT EXISTS idx_attachment_parts_cid
            ON attachment_parts(message_id, content_id);",
    )?;
    if table_exists(tx, "attachments_blob")? {
        tx.execute_batch(
            "INSERT OR IGNORE INTO attachment_parts
                (message_id, part_index, filename, mime_type, content_id, inline, data)
             SELECT message_id,
                    ROW_NUMBER() OVER (PARTITION BY message_id ORDER BY rowid) - 1,
                    filename, mime_type, NULL, 0, data
             FROM attachments_blob;
             DROP TABLE attachments_blob;",
        )?;
    }
    Ok(())
}

/// Re-keys every stored message with the Message-ID based threading used at
/// upsert time (union of Message-ID, References and In-Reply-To). Legacy
/// local sent records, which carry no ids, follow the thread they were
/// recorded under.
fn migrate_v3_rekey_threads(tx: &Transaction<'_>) -> anyhow::Result<()> {
    struct Row {
        id: String,
        account_id: String,
        ids: Vec<String>,
        root: Option<String>,
        old_key: String,
        sort_epoch: i64,
        local: bool,
    }
    let rows: Vec<Row> = {
        let mut stmt = tx.prepare(
            "SELECT id, account_id, message_id, in_reply_to, references_hdr, thread_key,
                    sort_epoch, imap_uid, imap_mailbox
             FROM messages ORDER BY account_id, sort_epoch, id",
        )?;
        stmt.query_map([], |row| {
            let message_id: Option<String> = row.get(2)?;
            let in_reply_to: Option<String> = row.get(3)?;
            let references_hdr: Option<String> = row.get(4)?;
            let uid: i64 = row.get(7)?;
            let mailbox: String = row.get(8)?;
            let own = message_id.as_deref().and_then(normalize_msg_id);
            let refs = parse_references(references_hdr.as_deref());
            let irt = in_reply_to.as_deref().and_then(normalize_msg_id);
            let root = refs.first().cloned().or(irt.clone()).or(own.clone());
            let mut ids = link_ids(own.as_deref(), irt.as_deref(), &refs);
            ids.extend(own);
            Ok(Row {
                id: row.get(0)?,
                account_id: row.get(1)?,
                ids,
                root,
                old_key: row.get(5)?,
                sort_epoch: row.get(6)?,
                local: uid <= 0 && mailbox.is_empty(),
            })
        })?
        .collect::<Result<_, _>>()?
    };

    let mut start = 0;
    while start < rows.len() {
        let account = rows[start].account_id.clone();
        let end = rows[start..]
            .iter()
            .position(|r| r.account_id != account)
            .map_or(rows.len(), |p| start + p);
        let acct_rows = &rows[start..end];

        let mut dsu = Dsu::new(acct_rows.len());
        let mut owner: HashMap<&str, usize> = HashMap::new();
        for (i, row) in acct_rows.iter().enumerate() {
            for id in &row.ids {
                match owner.get(id.as_str()) {
                    Some(&j) => dsu.union(i, j),
                    None => {
                        owner.insert(id, i);
                    }
                }
            }
        }

        // Rows are in chronological order, so the first row seen per group
        // names it, as it would have when arriving first at upsert.
        let mut group_key: HashMap<usize, String> = HashMap::new();
        let mut new_keys: Vec<Option<String>> = vec![None; acct_rows.len()];
        for (i, row) in acct_rows.iter().enumerate() {
            if let Some(root) = &row.root {
                let g = dsu.find(i);
                let key = group_key
                    .entry(g)
                    .or_insert_with(|| format!("mid:{root}"))
                    .clone();
                new_keys[i] = Some(key);
            }
        }
        for (i, row) in acct_rows.iter().enumerate() {
            if new_keys[i].is_some() {
                continue;
            }
            let mut key = row.old_key.clone();
            if row.local && !row.old_key.starts_with("draft:") {
                // A legacy local reply: follow the latest message it was
                // filed with (by the old subject key) that predates it.
                let sibling = acct_rows
                    .iter()
                    .enumerate()
                    .filter(|(j, r)| r.old_key == row.old_key && new_keys[*j].is_some() && r.root.is_some())
                    .filter(|(_, r)| r.sort_epoch <= row.sort_epoch)
                    .max_by_key(|(_, r)| r.sort_epoch)
                    .or_else(|| {
                        acct_rows
                            .iter()
                            .enumerate()
                            .filter(|(j, r)| r.old_key == row.old_key && new_keys[*j].is_some() && r.root.is_some())
                            .min_by_key(|(_, r)| r.sort_epoch)
                    });
                if let Some((j, _)) = sibling
                    && let Some(k) = &new_keys[j]
                {
                    key = k.clone();
                }
            }
            new_keys[i] = Some(key);
        }

        for (row, key) in acct_rows.iter().zip(new_keys) {
            let Some(key) = key else { continue };
            if key == row.old_key {
                continue;
            }
            tx.execute(
                "UPDATE messages SET thread_key = ?1 WHERE id = ?2",
                params![key, row.id],
            )?;
            tx.execute(
                "UPDATE messages_fts SET thread_id = ?1 WHERE msg_id = ?2",
                params![format!("{account}::{key}"), row.id],
            )?;
        }
        start = end;
    }
    Ok(())
}

struct Dsu {
    parent: Vec<usize>,
}

impl Dsu {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            // Keep the older (lower index) root.
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.parent[hi] = lo;
        }
    }
}

// ---------------------------------------------------------------------------
// Threading and row writes

/// References are stored space-separated, bare (older rows hold one id).
fn parse_references(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split_whitespace()
        .filter_map(normalize_msg_id)
        .collect()
}

/// Ids a message links to: References ∪ In-Reply-To, deduplicated, without
/// its own Message-ID.
fn link_ids(own: Option<&str>, in_reply_to: Option<&str>, references: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let irt = in_reply_to.and_then(normalize_msg_id);
    for id in references.iter().cloned().chain(irt) {
        if Some(id.as_str()) != own && !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// JWZ-lite thread assignment, per account:
/// - join an existing thread if a stored message has a Message-ID this
///   message references, has this message's own Message-ID (another copy), or
///   references any of those ids (children and siblings);
/// - if that hits several threads, merge them into one;
/// - otherwise start `mid:<root>`, root being the first References entry,
///   else In-Reply-To, else the message's own Message-ID;
/// - messages with no ids at all keep their fallback (subject) key.
pub(crate) fn assign_thread_key(tx: &Transaction<'_>, email: &ParsedEmail) -> anyhow::Result<String> {
    let own = email.message_id.as_deref().and_then(normalize_msg_id);
    let refs: Vec<String> = email.references.iter().filter_map(|r| normalize_msg_id(r)).collect();
    let in_reply_to = email.in_reply_to.as_deref().and_then(normalize_msg_id);
    let links = link_ids(own.as_deref(), in_reply_to.as_deref(), &refs);
    let Some(root) = refs.first().cloned().or(in_reply_to).or(own.clone()) else {
        return Ok(email.thread_key.clone());
    };
    let root_key = format!("mid:{root}");

    let mut probe = links;
    probe.extend(own);
    let mut found: BTreeSet<String> = BTreeSet::new();
    {
        let mut by_id = tx.prepare_cached(
            "SELECT DISTINCT thread_key FROM messages WHERE account_id = ?1 AND message_id = ?2",
        )?;
        let mut by_ref = tx.prepare_cached(
            "SELECT DISTINCT m.thread_key FROM message_refs r JOIN messages m ON m.id = r.row_id
             WHERE r.account_id = ?1 AND r.ref_id = ?2",
        )?;
        for id in &probe {
            for key in by_id.query_map(params![email.account_id, id], |row| row.get(0))? {
                found.insert(key?);
            }
            for key in by_ref.query_map(params![email.account_id, id], |row| row.get(0))? {
                found.insert(key?);
            }
        }
    }
    if found.is_empty() {
        return Ok(root_key);
    }

    let target = if found.contains(&root_key) {
        root_key
    } else {
        let mut oldest: Option<(i64, String)> = None;
        for key in &found {
            let epoch: i64 = tx.query_row(
                "SELECT COALESCE(MIN(sort_epoch), 0) FROM messages
                 WHERE account_id = ?1 AND thread_key = ?2",
                params![email.account_id, key],
                |row| row.get(0),
            )?;
            if oldest.as_ref().is_none_or(|(e, _)| epoch < *e) {
                oldest = Some((epoch, key.clone()));
            }
        }
        oldest.map(|(_, k)| k).unwrap_or(root_key)
    };
    for key in found.iter().filter(|k| **k != target) {
        rekey_thread(tx, &email.account_id, key, &target)?;
    }
    Ok(target)
}

fn rekey_thread(tx: &Transaction<'_>, account_id: &str, from: &str, to: &str) -> anyhow::Result<()> {
    tx.execute(
        "UPDATE messages SET thread_key = ?1 WHERE account_id = ?2 AND thread_key = ?3",
        params![to, account_id, from],
    )?;
    tx.execute(
        "UPDATE messages_fts SET thread_id = ?1 WHERE thread_id = ?2",
        params![format!("{account_id}::{to}"), format!("{account_id}::{from}")],
    )?;
    crate::snooze::rekey(tx, &format!("{account_id}::{from}"), &format!("{account_id}::{to}"))?;
    Ok(())
}

pub(crate) fn write_refs(tx: &Transaction<'_>, row_id: &str, account_id: &str, ids: &[String]) -> anyhow::Result<()> {
    tx.execute("DELETE FROM message_refs WHERE row_id = ?1", params![row_id])?;
    let mut stmt = tx.prepare_cached(
        "INSERT OR IGNORE INTO message_refs (row_id, account_id, ref_id) VALUES (?1, ?2, ?3)",
    )?;
    for id in ids {
        stmt.execute(params![row_id, account_id, id])?;
    }
    Ok(())
}

pub(crate) fn write_message_row(tx: &Transaction<'_>, email: &ParsedEmail, thread_key: &str) -> anyhow::Result<()> {
    let from_json = serde_json::to_string(&email.from)?;
    let to_json = serde_json::to_string(&email.to)?;
    let cc_json = serde_json::to_string(&email.cc)?;
    let bcc_json = serde_json::to_string(&email.bcc)?;
    let reply_to_json = serde_json::to_string(&email.reply_to)?;
    let unsubscribe_json = email.unsubscribe.as_ref().map(serde_json::to_string).transpose()?;
    let delivered_to = (!email.delivered_to.is_empty())
        .then(|| serde_json::to_string(&email.delivered_to))
        .transpose()?;
    let blocks_json = serde_json::to_string(&email.body_blocks)?;
    let att_metas: Vec<Attachment> = email.attachments.iter().map(|a| a.meta.clone()).collect();
    let att_json = serde_json::to_string(&att_metas)?;

    let message_id = email.message_id.as_deref().and_then(normalize_msg_id);
    let in_reply_to = email.in_reply_to.as_deref().and_then(normalize_msg_id);
    let references: Vec<String> = email.references.iter().filter_map(|r| normalize_msg_id(r)).collect();
    let references_hdr = if references.is_empty() {
        None
    } else {
        Some(references.join(" "))
    };

    // Local rows have no IMAP location; give each its own non-positive uid so
    // UNIQUE(account_id, imap_mailbox, imap_uid) doesn't reject the second one.
    let imap_uid: i64 = if email.imap_mailbox.is_empty() && email.imap_uid == 0 {
        tx.query_row(
            "SELECT COALESCE(
                (SELECT imap_uid FROM messages WHERE id = ?2),
                (SELECT COALESCE(MIN(imap_uid), 1) - 1 FROM messages
                 WHERE account_id = ?1 AND imap_mailbox = '' AND imap_uid <= 0))",
            params![email.account_id, email.id],
            |row| row.get(0),
        )?
    } else {
        email.imap_uid as i64
    };

    tx.execute(
        "INSERT INTO messages (
            id, account_id, folder, imap_mailbox, imap_uid,
            message_id, in_reply_to, references_hdr, thread_key,
            subject, snippet, from_json, to_json, cc_json,
            timestamp, sort_epoch, unread, flagged,
            body_blocks_json, raw_html, has_remote_images, attachments_json,
            reply_to_json, bcc_json, unsubscribe_json, delivered_to
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5,
            ?6, ?7, ?8, ?9,
            ?10, ?11, ?12, ?13, ?14,
            ?15, ?16, ?17, ?18,
            ?19, ?20, ?21, ?22,
            ?23, ?24, ?25, ?26
        )
        ON CONFLICT(id) DO UPDATE SET
            folder = excluded.folder,
            unread = excluded.unread,
            flagged = excluded.flagged,
            subject = excluded.subject,
            snippet = excluded.snippet,
            message_id = excluded.message_id,
            in_reply_to = excluded.in_reply_to,
            references_hdr = excluded.references_hdr,
            reply_to_json = excluded.reply_to_json,
            bcc_json = excluded.bcc_json,
            unsubscribe_json = excluded.unsubscribe_json,
            delivered_to = excluded.delivered_to,
            body_blocks_json = excluded.body_blocks_json,
            raw_html = excluded.raw_html,
            has_remote_images = excluded.has_remote_images,
            attachments_json = excluded.attachments_json",
        params![
            email.id,
            email.account_id,
            email.folder.as_db_str(),
            email.imap_mailbox,
            imap_uid,
            message_id,
            in_reply_to,
            references_hdr,
            thread_key,
            email.subject,
            email.snippet,
            from_json,
            to_json,
            cc_json,
            email.timestamp,
            email.sort_epoch,
            email.unread as i64,
            email.flagged as i64,
            blocks_json,
            email.raw_html,
            email.has_remote_images as i64,
            att_json,
            reply_to_json,
            bcc_json,
            unsubscribe_json,
            delivered_to,
        ],
    )?;

    write_refs(
        tx,
        &email.id,
        &email.account_id,
        &link_ids(message_id.as_deref(), in_reply_to.as_deref(), &references),
    )?;

    let thread_id = format!("{}::{}", email.account_id, thread_key);
    let body_text = flatten_blocks_for_fts(&email.body_blocks);
    let sender = email.from.display_full();
    let recipients = [&email.to, &email.cc, &email.bcc]
        .into_iter()
        .flatten()
        .map(Address::display_full)
        .collect::<Vec<_>>()
        .join(", ");
    let attachments = email
        .attachments
        .iter()
        .map(|a| a.meta.filename.as_str())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    tx.execute(
        "DELETE FROM messages_fts WHERE msg_id = ?1",
        params![email.id],
    )?;
    tx.execute(
        "INSERT INTO messages_fts
            (msg_id, thread_id, subject, sender, recipients, attachments, body_text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            email.id,
            thread_id,
            email.subject,
            sender,
            recipients,
            attachments,
            body_text
        ],
    )?;

    tx.execute(
        "DELETE FROM attachment_parts WHERE message_id = ?1",
        params![email.id],
    )?;
    for (part_index, att) in email.attachments.iter().enumerate() {
        tx.execute(
            "INSERT INTO attachment_parts
                (message_id, part_index, filename, mime_type, content_id, inline, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                email.id,
                part_index as i64,
                att.meta.filename,
                att.meta.mime_type,
                att.meta.content_id,
                att.meta.inline as i64,
                att.bytes,
            ],
        )?;
    }
    Ok(())
}

/// A cached message row's folder and unread state, for undoing a move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowState {
    pub row_id: String,
    pub folder: FolderRole,
    pub unread: bool,
}

/// `name` and the mailboxes below it (those named `name` + delimiter + ...).
fn mailbox_family(
    tx: &Transaction<'_>,
    account_id: &str,
    name: &str,
    delimiter: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let delim = delimiter.filter(|d| !d.is_empty()).unwrap_or("/");
    let prefix = format!("{name}{delim}");
    let mut stmt = tx.prepare("SELECT name FROM mailboxes WHERE account_id = ?1")?;
    let all: Vec<String> = stmt
        .query_map(params![account_id], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut family: Vec<String> = all
        .into_iter()
        .filter(|n| n == name || n.starts_with(&prefix))
        .collect();
    if !family.iter().any(|n| n == name) {
        family.push(name.to_string());
    }
    Ok(family)
}

fn delete_message_row(tx: &Transaction<'_>, row_id: &str) -> anyhow::Result<()> {
    tx.execute("DELETE FROM messages_fts WHERE msg_id = ?1", params![row_id])?;
    tx.execute("DELETE FROM attachment_parts WHERE message_id = ?1", params![row_id])?;
    tx.execute("DELETE FROM message_refs WHERE row_id = ?1", params![row_id])?;
    tx.execute("DELETE FROM messages WHERE id = ?1", params![row_id])?;
    Ok(())
}

fn imap_ref(account_id: &str, copy: &MessageCopy) -> Option<(String, String, u32)> {
    Some((account_id.to_string(), copy.imap_mailbox.clone()?, copy.imap_uid?))
}

// ---------------------------------------------------------------------------
// Loading

struct StoredRow {
    id: String,
    account_id: String,
    folder: FolderRole,
    imap_mailbox: String,
    imap_uid: i64,
    message_id: Option<String>,
    in_reply_to: Option<String>,
    references_hdr: Option<String>,
    thread_key: String,
    subject: String,
    snippet: String,
    from_json: String,
    to_json: String,
    cc_json: String,
    bcc_json: String,
    reply_to_json: String,
    timestamp: String,
    sort_epoch: i64,
    unread: bool,
    flagged: bool,
    blocks_json: String,
    raw_html: Option<String>,
    has_remote_images: bool,
    att_json: String,
    unsubscribe_json: Option<String>,
    delivered_to: Option<String>,
}

impl StoredRow {
    fn copy(&self) -> MessageCopy {
        MessageCopy {
            row_id: self.id.clone(),
            folder: self.folder,
            imap_mailbox: Some(self.imap_mailbox.clone()).filter(|m| !m.is_empty()),
            imap_uid: u32::try_from(self.imap_uid).ok().filter(|&u| u > 0),
        }
    }
}

fn build_thread(thread_id: String, rows: Vec<StoredRow>, now: &jiff::Zoned) -> Thread {
    let account_id = rows.first().map(|r| r.account_id.clone()).unwrap_or_default();

    let mut groups: Vec<Vec<StoredRow>> = Vec::new();
    let mut by_mid: HashMap<String, usize> = HashMap::new();
    for row in rows {
        match row.message_id.clone() {
            Some(mid) => match by_mid.get(&mid) {
                Some(&idx) => groups[idx].push(row),
                None => {
                    by_mid.insert(mid, groups.len());
                    groups.push(vec![row]);
                }
            },
            None => groups.push(vec![row]),
        }
    }

    let mut messages: Vec<Message> = groups
        .into_iter()
        .map(|group| build_message(group, now))
        .collect();
    messages.sort_by(|a, b| a.sort_epoch.cmp(&b.sort_epoch).then_with(|| a.id.cmp(&b.id)));

    let latest = messages.last();
    let mut thread = Thread {
        id: thread_id,
        account_id,
        subject: latest.map(|m| m.subject.clone()).unwrap_or_default(),
        snippet: messages
            .iter()
            .rev()
            .map(|m| m.snippet.as_str())
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_string(),
        last_timestamp: latest
            .map(|m| {
                if m.timestamp == "unknown" {
                    m.timestamp.clone()
                } else {
                    format_list_timestamp(m.sort_epoch, now)
                }
            })
            .unwrap_or_default(),
        ..Default::default()
    };
    thread.messages = messages;
    thread.refresh_state();
    thread
}

/// Builds one logical message from the copies sharing a Message-ID. Inbox,
/// Sent, Drafts and Trash copies are preferred over Archive / All Mail ones,
/// synced copies over local records; all copies stay in `copies`.
fn build_message(mut group: Vec<StoredRow>, now: &jiff::Zoned) -> Message {
    let best_idx = group
        .iter()
        .enumerate()
        .min_by_key(|(i, r)| (r.folder.copy_preference(), (r.imap_uid <= 0) as u8, *i))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let unread = group.iter().any(|r| r.unread);
    let flagged = group.iter().any(|r| r.flagged);
    let best = group.swap_remove(best_idx);
    let mut copies = vec![best.copy()];
    copies.extend(group.iter().map(StoredRow::copy));

    let raw_html = best
        .raw_html
        .filter(|h| !crate::mime::is_synthetic_plain_html(h));
    let has_remote_images = raw_html.is_some() && best.has_remote_images;
    let timestamp = if best.timestamp == "unknown" {
        best.timestamp
    } else {
        format_message_timestamp(best.sort_epoch, now)
    };
    let preferred = &copies[0];

    Message {
        id: best.id,
        from: serde_json::from_str(&best.from_json)
            .unwrap_or_else(|_| Address::from_email("unknown@unknown")),
        to: serde_json::from_str(&best.to_json).unwrap_or_default(),
        cc: serde_json::from_str(&best.cc_json).unwrap_or_default(),
        bcc: serde_json::from_str(&best.bcc_json).unwrap_or_default(),
        reply_to: serde_json::from_str(&best.reply_to_json).unwrap_or_default(),
        subject: best.subject,
        snippet: best.snippet,
        timestamp,
        body_blocks: serde_json::from_str(&best.blocks_json).unwrap_or_default(),
        raw_html,
        has_remote_images,
        attachments: serde_json::from_str(&best.att_json).unwrap_or_default(),
        imap_uid: preferred.imap_uid,
        imap_mailbox: preferred.imap_mailbox.clone(),
        message_id: best.message_id,
        in_reply_to: best.in_reply_to,
        references: parse_references(best.references_hdr.as_deref()),
        sort_epoch: best.sort_epoch,
        folder: best.folder,
        unread,
        flagged,
        unsubscribe: best.unsubscribe_json.and_then(|j| serde_json::from_str(&j).ok()),
        delivered_to: best
            .delivered_to
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default(),
        copies,
    }
}

// ---------------------------------------------------------------------------
// Helpers

pub(crate) fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn first_line_snippet(body_text: &str) -> String {
    body_text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(160)
        .collect()
}

pub(crate) fn local_message_snippet(body_text: &str, attachments: &[ParsedAttachment]) -> String {
    let line = first_line_snippet(body_text);
    if !line.is_empty() {
        return line;
    }
    match attachments {
        [] => String::new(),
        [one] => format!("Attached: {}", one.meta.filename),
        many => format!("Attached {} files", many.len()),
    }
}

fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn sanitize_filename(filename: &str) -> String {
    let clean: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.chars().all(|c| c == '.') {
        "attachment.bin".to_string()
    } else {
        clean
    }
}

/// Creates `dir/name`, or "stem (1).ext", "stem (2).ext", ... if taken.
fn write_new_file(dir: &Path, name: &str, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    use std::io::Write;
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name)
        .to_string();
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_string);
    for n in 0..10_000u32 {
        let candidate = match (n, &ext) {
            (0, _) => name.to_string(),
            (n, Some(ext)) => format!("{stem} ({n}).{ext}"),
            (n, None) => format!("{stem} ({n})"),
        };
        let dest = dir.join(candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(dest);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    anyhow::bail!("no free file name for {name} in {}", dir.display())
}

/// The user's download directory: `$XDG_DOWNLOAD_DIR`, else the
/// `XDG_DOWNLOAD_DIR` entry of `user-dirs.dirs`, else `$HOME/Downloads`.
pub fn download_dir() -> PathBuf {
    resolve_download_dir(
        std::env::var_os("XDG_DOWNLOAD_DIR"),
        std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from),
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from),
    )
}

fn resolve_download_dir(
    xdg_download_dir: Option<OsString>,
    home: Option<PathBuf>,
    config_home: Option<PathBuf>,
) -> PathBuf {
    let expand = |raw: &str| -> Option<PathBuf> {
        let raw = raw.trim();
        let path = match (raw.strip_prefix("$HOME"), &home) {
            (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
            (Some(_), None) => return None,
            (None, _) => PathBuf::from(raw),
        };
        path.is_absolute().then_some(path)
    };
    if let Some(dir) = xdg_download_dir
        .as_ref()
        .and_then(|d| d.to_str())
        .and_then(expand)
    {
        return dir;
    }
    let user_dirs = config_home
        .or_else(|| home.as_ref().map(|h| h.join(".config")))
        .map(|c| c.join("user-dirs.dirs"));
    if let Some(contents) = user_dirs.and_then(|p| std::fs::read_to_string(p).ok()) {
        for line in contents.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if let Some(value) = line.strip_prefix("XDG_DOWNLOAD_DIR=")
                && let Some(dir) = expand(value.trim().trim_matches('"'))
            {
                return dir;
            }
        }
    }
    home.map(|h| h.join("Downloads"))
        .unwrap_or_else(std::env::temp_dir)
}

fn flatten_blocks_for_fts(blocks: &[BodyBlock]) -> String {
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            BodyBlock::Heading(s)
            | BodyBlock::Paragraph(s)
            | BodyBlock::Quote(s)
            | BodyBlock::Code(s) => parts.push(s.as_str()),
            BodyBlock::BulletList(items) => {
                for item in items {
                    parts.push(item.as_str());
                }
            }
            BodyBlock::Divider => {}
        }
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mime::parse_rfc822;

    /// A fresh directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "filamentmail-test-{tag}-{}-{nanos}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn db(&self) -> MailDb {
            MailDb::open(&self.0.join("mail.db")).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const ACC: &str = "acc";

    fn mail(
        mailbox: &str,
        role: FolderRole,
        uid: u32,
        headers: &[(&str, &str)],
        epoch_day: u32,
    ) -> ParsedEmail {
        let mut raw = String::new();
        for (name, value) in headers {
            raw.push_str(&format!("{name}: {value}\r\n"));
        }
        if !headers.iter().any(|(n, _)| *n == "From") {
            raw.push_str("From: Alice <alice@example.com>\r\n");
        }
        raw.push_str(&format!(
            "To: me@example.com\r\nDate: {epoch_day:02} Nov 2026 10:00:00 +0000\r\n\r\nbody {uid}\r\n"
        ));
        parse_rfc822(raw.as_bytes(), ACC, role, mailbox, uid, true, false)
    }

    fn inbox(uid: u32, headers: &[(&str, &str)], day: u32) -> ParsedEmail {
        mail("INBOX", FolderRole::Inbox, uid, headers, day)
    }

    fn key_of(db: &MailDb, row_id: &str) -> String {
        db.conn
            .query_row(
                "SELECT thread_key FROM messages WHERE id = ?1",
                params![row_id],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn row(uid: u32) -> String {
        format!("{ACC}:INBOX:{uid}")
    }

    #[test]
    fn replies_join_their_parent_thread() {
        let tmp = TempDir::new("reply");
        let mut db = tmp.db();
        db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>"), ("Subject", "Plan")], 1))
            .unwrap();
        db.upsert_parsed_email(&inbox(
            2,
            &[
                ("Message-ID", "<b@x>"),
                ("In-Reply-To", "<a@x>"),
                ("References", "<a@x>"),
                ("Subject", "Re: Plan"),
            ],
            2,
        ))
        .unwrap();
        // Only In-Reply-To, different subject.
        db.upsert_parsed_email(&inbox(
            3,
            &[("Message-ID", "<c@x>"), ("In-Reply-To", "<b@x>"), ("Subject", "changed")],
            3,
        ))
        .unwrap();
        assert_eq!(key_of(&db, &row(1)), "mid:a@x");
        assert_eq!(key_of(&db, &row(2)), "mid:a@x");
        assert_eq!(key_of(&db, &row(3)), "mid:a@x");
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].messages.len(), 3);
        assert_eq!(threads[0].messages[2].references, Vec::<String>::new());
        assert_eq!(threads[0].messages[1].references, vec!["a@x".to_string()]);
    }

    #[test]
    fn thread_ids_for_uids_maps_server_hits_to_threads() {
        let tmp = TempDir::new("uidhits");
        let mut db = tmp.db();
        db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>"), ("Subject", "Plan")], 1))
            .unwrap();
        db.upsert_parsed_email(&inbox(
            2,
            &[("Message-ID", "<b@x>"), ("In-Reply-To", "<a@x>"), ("Subject", "Re: Plan")],
            2,
        ))
        .unwrap();
        db.upsert_parsed_email(&inbox(3, &[("Message-ID", "<c@x>"), ("Subject", "Other")], 3))
            .unwrap();
        db.upsert_parsed_email(&mail(
            "Archive",
            FolderRole::Archive,
            1,
            &[("Message-ID", "<d@x>"), ("Subject", "Old")],
            4,
        ))
        .unwrap();

        let plan = format!("{ACC}::{}", key_of(&db, &row(1)));
        let other = format!("{ACC}::{}", key_of(&db, &row(3)));
        let hits = db.thread_ids_for_uids(ACC, "INBOX", &[1, 2, 99]).unwrap();
        assert_eq!(hits, HashSet::from([plan.clone()]));
        let hits = db.thread_ids_for_uids(ACC, "INBOX", &[2, 3]).unwrap();
        assert_eq!(hits, HashSet::from([plan, other]));
        // Same UID, other mailbox or account: not a hit here.
        assert!(db.thread_ids_for_uids("nobody", "INBOX", &[1]).unwrap().is_empty());
        assert!(db.thread_ids_for_uids(ACC, "INBOX", &[]).unwrap().is_empty());
        // The ids match what load_threads builds.
        let loaded: HashSet<String> = db.load_threads().unwrap().into_iter().map(|t| t.id).collect();
        let archived = db.thread_ids_for_uids(ACC, "Archive", &[1]).unwrap();
        assert_eq!(archived.len(), 1);
        assert!(archived.is_subset(&loaded));
    }

    #[test]
    fn out_of_order_arrival_and_thread_merging() {
        let tmp = TempDir::new("order");
        let mut db = tmp.db();
        // Reply arrives first, referencing a parent we don't have yet.
        db.upsert_parsed_email(&inbox(
            2,
            &[("Message-ID", "<b@x>"), ("References", "<a@x>"), ("Subject", "Re: Plan")],
            2,
        ))
        .unwrap();
        db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>"), ("Subject", "Plan")], 1))
            .unwrap();
        assert_eq!(key_of(&db, &row(1)), key_of(&db, &row(2)));

        // Two separate threads: {c} and {e -> d (missing)}.
        db.upsert_parsed_email(&inbox(3, &[("Message-ID", "<c@x>"), ("Subject", "Topic")], 3))
            .unwrap();
        db.upsert_parsed_email(&inbox(
            5,
            &[("Message-ID", "<e@x>"), ("In-Reply-To", "<d@x>"), ("Subject", "Re: Topic")],
            5,
        ))
        .unwrap();
        assert_ne!(key_of(&db, &row(3)), key_of(&db, &row(5)));
        let before = db.search_fts_thread_ids("body").unwrap();
        assert_eq!(before.len(), 3);

        // d replies to c and is the missing parent of e: the threads merge.
        db.upsert_parsed_email(&inbox(
            4,
            &[("Message-ID", "<d@x>"), ("In-Reply-To", "<c@x>"), ("Subject", "Re: Topic")],
            4,
        ))
        .unwrap();
        let k = key_of(&db, &row(3));
        assert_eq!(k, "mid:c@x");
        assert_eq!(key_of(&db, &row(4)), k);
        assert_eq!(key_of(&db, &row(5)), k);
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 2);
        // FTS thread ids follow the merge.
        let hits = db.search_fts_thread_ids("body").unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.contains(&format!("{ACC}::mid:c@x")));
    }

    #[test]
    fn siblings_with_a_missing_parent_share_a_thread() {
        let tmp = TempDir::new("siblings");
        let mut db = tmp.db();
        db.upsert_parsed_email(&inbox(
            1,
            &[("Message-ID", "<b@x>"), ("References", "<root@x> <a@x>"), ("Subject", "Re: x")],
            1,
        ))
        .unwrap();
        db.upsert_parsed_email(&inbox(
            2,
            &[("Message-ID", "<c@x>"), ("In-Reply-To", "<a@x>"), ("Subject", "Re: x")],
            2,
        ))
        .unwrap();
        assert_eq!(key_of(&db, &row(1)), "mid:root@x");
        assert_eq!(key_of(&db, &row(2)), "mid:root@x");
    }

    #[test]
    fn unrelated_same_subject_mails_stay_separate() {
        let tmp = TempDir::new("receipts");
        let mut db = tmp.db();
        for uid in 1..=3 {
            let mid = format!("<receipt{uid}@shop>");
            db.upsert_parsed_email(&inbox(uid, &[("Message-ID", &mid), ("Subject", "Your receipt")], uid))
                .unwrap();
        }
        db.upsert_parsed_email(&inbox(4, &[("Message-ID", "<n1@x>")], 4)).unwrap();
        db.upsert_parsed_email(&inbox(5, &[("Message-ID", "<n2@x>")], 5)).unwrap();
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 5);
        assert!(threads.iter().all(|t| t.messages.len() == 1));
    }

    #[test]
    fn subject_fallback_only_without_any_ids() {
        let tmp = TempDir::new("subject");
        let mut db = tmp.db();
        db.upsert_parsed_email(&inbox(1, &[("Subject", "Lunch?")], 1)).unwrap();
        db.upsert_parsed_email(&inbox(2, &[("Subject", "Re: lunch?")], 2)).unwrap();
        db.upsert_parsed_email(&inbox(3, &[("Subject", "Dinner")], 3)).unwrap();
        db.upsert_parsed_email(&inbox(4, &[("Subject", "Lunch?"), ("Message-ID", "<l@x>")], 4))
            .unwrap();
        assert_eq!(key_of(&db, &row(1)), "subj:lunch?");
        assert_eq!(key_of(&db, &row(2)), "subj:lunch?");
        assert_eq!(key_of(&db, &row(3)), "subj:dinner");
        assert_eq!(key_of(&db, &row(4)), "mid:l@x");
    }

    #[test]
    fn mark_threads_read_returns_unread_copies_and_keeps_flags() {
        let tmp = TempDir::new("markread");
        let mut db = tmp.db();
        let a = [("Message-ID", "<a@x>"), ("Subject", "One")];
        db.upsert_parsed_email(&inbox(1, &a, 1)).unwrap();
        db.upsert_parsed_email(&mail("[Gmail]/All Mail", FolderRole::Archive, 50, &a, 1))
            .unwrap();
        db.upsert_parsed_email(&inbox(2, &[("Message-ID", "<b@x>"), ("Subject", "Two")], 2))
            .unwrap();
        let one = db
            .load_threads()
            .unwrap()
            .into_iter()
            .find(|t| t.subject == "One")
            .unwrap();
        db.update_thread_flags(&one.id, true, true).unwrap();

        let mut refs = db.mark_threads_read(std::slice::from_ref(&one.id)).unwrap();
        refs.sort();
        assert_eq!(
            refs,
            vec![
                (ACC.to_string(), "INBOX".to_string(), 1),
                (ACC.to_string(), "[Gmail]/All Mail".to_string(), 50),
            ]
        );
        let threads = db.load_threads().unwrap();
        let one = threads.iter().find(|t| t.subject == "One").unwrap();
        assert!(!one.unread);
        assert!(one.flagged, "flags are left alone");
        assert!(threads.iter().find(|t| t.subject == "Two").unwrap().unread);
        // Already read: nothing to push.
        assert!(db.mark_threads_read(std::slice::from_ref(&one.id)).unwrap().is_empty());

        assert_eq!(db.mark_mailbox_read(ACC, "INBOX").unwrap(), 1);
        assert!(db.load_threads().unwrap().iter().all(|t| !t.unread));
    }

    #[test]
    fn user_folder_messages_are_not_archived() {
        let tmp = TempDir::new("custom");
        let mut db = tmp.db();
        let mbox = |name: &str, role: Option<FolderRole>| MailboxInfo {
            account_id: ACC.to_string(),
            name: name.to_string(),
            delimiter: Some("/".to_string()),
            role,
            unread_count: 0,
        };
        db.replace_account_mailboxes(
            ACC,
            &[mbox("INBOX", Some(FolderRole::Inbox)), mbox("Archive", Some(FolderRole::Archive)), mbox("Receipts", None)],
        )
        .unwrap();
        // How rows used to be stored: user folders under the archive role.
        db.upsert_parsed_email(&mail("Receipts", FolderRole::Archive, 1, &[("Message-ID", "<r@x>"), ("Subject", "Receipt")], 1))
            .unwrap();
        db.upsert_parsed_email(&mail("Archive", FolderRole::Archive, 2, &[("Message-ID", "<a@x>"), ("Subject", "Old")], 2))
            .unwrap();
        // Archived from the Inbox, server move still pending.
        db.upsert_parsed_email(&mail("INBOX", FolderRole::Archive, 3, &[("Message-ID", "<p@x>"), ("Subject", "Pending")], 3))
            .unwrap();

        let tx = db.conn.unchecked_transaction().unwrap();
        migrate_v4_custom_folders(&tx).unwrap();
        tx.commit().unwrap();

        let threads = db.load_threads().unwrap();
        let by_subject = |s: &str| threads.iter().find(|t| t.subject == s).unwrap();
        let receipt = by_subject("Receipt");
        assert_eq!(receipt.messages[0].folder, FolderRole::Custom);
        assert!(!receipt.in_folder(FolderRole::Archive));
        assert!(receipt.in_mailbox("Receipts"));
        assert!(by_subject("Old").in_folder(FolderRole::Archive));
        assert!(by_subject("Pending").in_folder(FolderRole::Archive));

        // New syncs store user folders as Custom directly.
        db.upsert_parsed_email(&mail("Receipts", FolderRole::Custom, 4, &[("Message-ID", "<n@x>"), ("Subject", "New receipt")], 4))
            .unwrap();
        let threads = db.load_threads().unwrap();
        let fresh = threads.iter().find(|t| t.subject == "New receipt").unwrap();
        assert!(!fresh.in_folder(FolderRole::Archive));
        assert!(fresh.in_mailbox("Receipts"));
    }

    #[test]
    fn copies_are_deduplicated_and_threads_belong_to_every_folder() {
        let tmp = TempDir::new("copies");
        let mut db = tmp.db();
        let original = [("Message-ID", "<a@x>"), ("Subject", "Trip")];
        db.upsert_parsed_email(&inbox(1, &original, 1)).unwrap();
        db.upsert_parsed_email(&mail("[Gmail]/All Mail", FolderRole::Archive, 50, &original, 1))
            .unwrap();
        let reply = [
            ("Message-ID", "<b@x>"),
            ("In-Reply-To", "<a@x>"),
            ("References", "<a@x>"),
            ("Subject", "Re: Trip"),
            ("From", "Me <me@example.com>"),
        ];
        db.upsert_parsed_email(&mail("[Gmail]/Sent Mail", FolderRole::Sent, 7, &reply, 2))
            .unwrap();
        db.upsert_parsed_email(&mail("[Gmail]/All Mail", FolderRole::Archive, 51, &reply, 2))
            .unwrap();

        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 1);
        let t = &threads[0];
        assert_eq!(t.messages.len(), 2);
        let first = &t.messages[0];
        assert_eq!(first.folder, FolderRole::Inbox);
        assert_eq!(first.imap_mailbox.as_deref(), Some("INBOX"));
        assert_eq!(first.copies.len(), 2);
        assert_eq!(t.messages[1].folder, FolderRole::Sent);
        assert!(t.in_folder(FolderRole::Inbox));
        assert!(t.in_folder(FolderRole::Sent));
        assert!(!t.in_folder(FolderRole::Archive));
        assert!(t.unread);

        // Archiving from Inbox only moves the INBOX copy.
        let refs = db
            .move_thread_folder(&t.id, &FolderSelection::Role(FolderRole::Inbox), FolderRole::Archive, false)
            .unwrap();
        assert_eq!(refs, vec![(ACC.to_string(), "INBOX".to_string(), 1)]);
        let t = &db.load_threads().unwrap()[0];
        assert!(!t.in_folder(FolderRole::Inbox));
        assert!(t.in_folder(FolderRole::Archive));
        assert!(t.in_folder(FolderRole::Sent));
        assert!(!t.messages[0].unread);

        // Flag updates still cover every copy.
        let refs = db.update_thread_flags(&t.id, false, true).unwrap();
        assert_eq!(refs.len(), 4);
    }

    #[test]
    fn delete_from_trash_removes_trashed_messages_only() {
        let tmp = TempDir::new("trash");
        let mut db = tmp.db();
        db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>")], 1)).unwrap();
        db.upsert_parsed_email(&mail(
            "Sent",
            FolderRole::Sent,
            3,
            &[("Message-ID", "<b@x>"), ("In-Reply-To", "<a@x>")],
            2,
        ))
        .unwrap();
        let id = db.load_threads().unwrap()[0].id.clone();
        let refs = db
            .move_thread_folder(&id, &FolderSelection::Role(FolderRole::Inbox), FolderRole::Trash, false)
            .unwrap();
        assert_eq!(refs, vec![(ACC.to_string(), "INBOX".to_string(), 1)]);
        let refs = db
            .move_thread_folder(&id, &FolderSelection::Role(FolderRole::Trash), FolderRole::Trash, true)
            .unwrap();
        assert_eq!(refs, vec![(ACC.to_string(), "INBOX".to_string(), 1)]);
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].messages.len(), 1);
        assert_eq!(threads[0].messages[0].folder, FolderRole::Sent);
        assert_eq!(db.search_fts_thread_ids("body").unwrap().len(), 1);
    }

    #[test]
    fn local_ids_are_unique_and_local_rows_do_not_collide() {
        let tmp = TempDir::new("local");
        let mut db = tmp.db();
        let me = Address::new("Me", "me@example.com");
        let to = vec![Address::from_email("alice@example.com")];
        let a = db.record_local_sent(ACC, me.clone(), to.clone(), "Hi", "one", None, None).unwrap();
        let b = db.record_local_sent(ACC, me.clone(), to.clone(), "Hi", "two", None, None).unwrap();
        let c = db
            .record_local_draft(ACC, me.clone(), to.clone(), Vec::new(), "", "draft")
            .unwrap();
        let d = db
            .record_local_draft(ACC, me.clone(), to.clone(), Vec::new(), "", "draft 2")
            .unwrap();
        let ids: HashSet<&String> = [&a, &b, &c, &d].into_iter().collect();
        assert_eq!(ids.len(), 4);
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 4);
        // Both sends without ids fall back to the subject thread; drafts stay apart.
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 3);
        assert!(threads.iter().all(|t| t.messages.iter().all(|m| m.imap_uid.is_none())));
    }

    #[test]
    fn local_sent_with_override_and_message_id_dedupes_with_synced_copy() {
        let tmp = TempDir::new("localsent");
        let mut db = tmp.db();
        db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>"), ("Subject", "Plan")], 1))
            .unwrap();
        let me = Address::new("Me", "me@example.com");
        let local = db
            .record_local_sent(
                ACC,
                me.clone(),
                vec![Address::from_email("alice@example.com")],
                "Re: Plan",
                "sounds good",
                Some("mid:a@x"),
                Some("<sent1@example.com>"),
            )
            .unwrap();
        assert_eq!(key_of(&db, &local), "mid:a@x");
        let threads = db.load_threads().unwrap();
        assert_eq!(threads[0].messages.len(), 2);
        assert!(threads[0].in_folder(FolderRole::Sent));

        // The synced Sent copy arrives later with the same Message-ID.
        db.upsert_parsed_email(&mail(
            "Sent",
            FolderRole::Sent,
            9,
            &[
                ("Message-ID", "<sent1@example.com>"),
                ("In-Reply-To", "<a@x>"),
                ("From", "Me <me@example.com>"),
            ],
            2,
        ))
        .unwrap();
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 1);
        let t = &threads[0];
        assert_eq!(t.messages.len(), 2);
        let sent = &t.messages[1];
        assert_eq!(sent.imap_uid, Some(9), "synced copy is preferred over the local record");
        assert_eq!(sent.copies.len(), 2);

        // A plain new compose with a Message-ID starts its own thread.
        let fresh = db
            .record_local_sent(ACC, me, Vec::new(), "New", "x", None, Some("n@example.com"))
            .unwrap();
        assert_eq!(key_of(&db, &fresh), "mid:n@example.com");
    }

    fn multipart_with_inline(uid: u32) -> ParsedEmail {
        let raw = "Message-ID: <cid@x>\r\n\
From: a@example.com\r\n\
Subject: pics\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"o\"\r\n\
\r\n\
--o\r\n\
Content-Type: multipart/related; boundary=\"r\"\r\n\
\r\n\
--r\r\n\
Content-Type: text/html\r\n\
\r\n\
<img src=\"cid:ii_abc123\"><img src=\"cid:part2.x@y\">\r\n\
--r\r\n\
Content-Type: image/png\r\n\
Content-Disposition: inline; filename=\"image.png\"\r\n\
Content-ID: <ii_abc123>\r\n\
\r\n\
INLINE1\r\n\
--r\r\n\
Content-Type: image/gif\r\n\
Content-Disposition: inline; filename=\"image.png\"\r\n\
Content-ID: <part2.x@y>\r\n\
\r\n\
INLINE2\r\n\
--r--\r\n\
--o\r\n\
Content-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
\r\n\
PDF\r\n\
--o--\r\n";
        parse_rfc822(raw.as_bytes(), ACC, FolderRole::Inbox, "INBOX", uid, false, false)
    }

    #[test]
    fn cid_lookup_prefers_content_id_and_keeps_same_named_parts() {
        let tmp = TempDir::new("cid");
        let mut db = tmp.db();
        db.upsert_parsed_email(&multipart_with_inline(1)).unwrap();
        let id = row(1);
        let get = |key: &str| {
            db.load_attachment_bytes(&id, key)
                .unwrap()
                .map(|(mime, bytes)| (mime, String::from_utf8(bytes).unwrap()))
        };
        assert_eq!(get("cid:ii_abc123"), Some(("image/png".into(), "INLINE1".into())));
        assert_eq!(get("<ii_abc123>"), Some(("image/png".into(), "INLINE1".into())));
        assert_eq!(get("CID:II_ABC123"), Some(("image/png".into(), "INLINE1".into())));
        assert_eq!(get("cid:part2.x@y"), Some(("image/gif".into(), "INLINE2".into())));
        assert_eq!(get("cid:part2.x%40y"), Some(("image/gif".into(), "INLINE2".into())));
        // Same filename twice: both parts survive, the first wins by name.
        assert_eq!(get("image.png"), Some(("image/png".into(), "INLINE1".into())));
        assert_eq!(get("report.pdf"), Some(("application/pdf".into(), "PDF".into())));
        // Fuzzy fallback on the part before '@'.
        assert_eq!(get("cid:part2.x@other"), Some(("image/gif".into(), "INLINE2".into())));
        assert_eq!(get("cid:"), None);
        assert_eq!(get("missing"), None);
        assert_eq!(db.load_all_attachments_for_message(&id).unwrap().len(), 3);

        let threads = db.load_threads().unwrap();
        let msg = &threads[0].messages[0];
        let visible: Vec<&str> = msg
            .visible_attachments()
            .iter()
            .map(|a| a.filename.as_str())
            .collect();
        assert_eq!(visible, vec!["report.pdf"]);
    }

    const OLD_SCHEMA: &str = "CREATE TABLE messages (
            id TEXT PRIMARY KEY, account_id TEXT NOT NULL, folder TEXT NOT NULL,
            imap_mailbox TEXT NOT NULL, imap_uid INTEGER NOT NULL, message_id TEXT,
            in_reply_to TEXT, references_hdr TEXT, thread_key TEXT NOT NULL,
            subject TEXT NOT NULL, snippet TEXT NOT NULL, from_json TEXT NOT NULL,
            to_json TEXT NOT NULL, cc_json TEXT NOT NULL, timestamp TEXT NOT NULL,
            sort_epoch INTEGER NOT NULL, unread INTEGER NOT NULL, flagged INTEGER NOT NULL,
            body_blocks_json TEXT NOT NULL, raw_html TEXT, has_remote_images INTEGER NOT NULL,
            attachments_json TEXT NOT NULL, UNIQUE(account_id, imap_mailbox, imap_uid));
        CREATE INDEX idx_messages_account_folder ON messages(account_id, folder, sort_epoch DESC);
        CREATE INDEX idx_messages_thread ON messages(account_id, thread_key, sort_epoch ASC);
        CREATE VIRTUAL TABLE messages_fts USING fts5(msg_id UNINDEXED, thread_id UNINDEXED,
            subject, sender, body_text);
        CREATE TABLE attachments_blob (message_id TEXT NOT NULL, filename TEXT NOT NULL,
            mime_type TEXT NOT NULL, data BLOB NOT NULL, PRIMARY KEY(message_id, filename));
        CREATE TABLE mailboxes (account_id TEXT NOT NULL, name TEXT NOT NULL, delimiter TEXT,
            role TEXT, PRIMARY KEY(account_id, name));";

    #[allow(clippy::too_many_arguments)]
    fn old_row(
        conn: &Connection,
        id: &str,
        folder: &str,
        mailbox: &str,
        uid: i64,
        message_id: Option<&str>,
        refs: Option<&str>,
        key: &str,
        subject: &str,
        epoch: i64,
    ) {
        conn.execute(
            "INSERT INTO messages VALUES (?1, 'acc', ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, 'snip',
                '{\"name\":null,\"email\":\"alice@example.com\"}', '[]', '[]', '2026-11-01 10:00',
                ?9, 1, 0, '[{\"Paragraph\":\"hello\"}]', NULL, 0,
                '[{\"filename\":\"a.pdf\",\"mime_type\":\"application/pdf\",\"size_bytes\":3}]')",
            params![id, folder, mailbox, uid, message_id, refs, key, subject, epoch],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages_fts VALUES (?1, ?2, ?3, 'alice', 'hello')",
            params![id, format!("acc::{key}"), subject],
        )
        .unwrap();
    }

    #[test]
    fn migrates_old_schema_preserving_data() {
        let tmp = TempDir::new("migrate");
        let path = tmp.0.join("mail.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(OLD_SCHEMA).unwrap();
            let k = "subj:your receipt";
            old_row(&conn, "acc:INBOX:1", "inbox", "INBOX", 1, Some("a@x"), None, k, "Your receipt", 100);
            old_row(&conn, "acc:INBOX:2", "inbox", "INBOX", 2, Some("b@x"), None, k, "Your receipt", 200);
            old_row(&conn, "acc:INBOX:3", "inbox", "INBOX", 3, Some("c@x"), Some("a@x"), k, "Re: Your receipt", 300);
            old_row(&conn, "local:acc:350", "sent", "", 0, None, None, k, "Re: Your receipt", 350);
            old_row(&conn, "acc:INBOX:4", "inbox", "INBOX", 4, Some("d@x"), None, k, "Your receipt", 400);
            old_row(&conn, "draft:acc:5", "drafts", "", -1, None, None, "draft:5", "(no subject)", 500);
            conn.execute_batch(
                "INSERT INTO attachments_blob VALUES ('acc:INBOX:1', 'a.pdf', 'application/pdf', X'504446');
                 INSERT INTO attachments_blob VALUES ('acc:INBOX:1', 'ii_old@x', 'image/png', X'494D47');
                 INSERT INTO mailboxes VALUES ('acc', 'INBOX', '/', 'inbox');",
            )
            .unwrap();
        }

        let db = MailDb::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        let compose_col: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('reply_drafts') WHERE name = 'compose_json'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(compose_col, 1, "reply drafts keep full-composer fields");
        assert_eq!(db.pending_op_count("acc").unwrap(), 0, "an empty queue of changes");
        // Bcc and the typed draft text are new columns, empty for old rows.
        let bcc: String = db
            .conn
            .query_row("SELECT bcc_json FROM messages WHERE id = 'draft:acc:5'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(bcc, "[]");
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 6);
        assert_eq!(key_of(&db, "acc:INBOX:1"), "mid:a@x");
        assert_eq!(key_of(&db, "acc:INBOX:3"), "mid:a@x");
        assert_eq!(key_of(&db, "local:acc:350"), "mid:a@x", "legacy local reply follows its thread");
        assert_eq!(key_of(&db, "acc:INBOX:2"), "mid:b@x");
        assert_eq!(key_of(&db, "acc:INBOX:4"), "mid:d@x");
        assert_eq!(key_of(&db, "draft:acc:5"), "draft:5");

        let fts: String = db
            .conn
            .query_row(
                "SELECT thread_id FROM messages_fts WHERE msg_id = 'acc:INBOX:3'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts, "acc::mid:a@x");

        // Attachments moved to the new table; old table gone.
        assert_eq!(
            db.load_attachment_bytes("acc:INBOX:1", "a.pdf").unwrap(),
            Some(("application/pdf".to_string(), b"PDF".to_vec()))
        );
        assert_eq!(
            db.load_attachment_bytes("acc:INBOX:1", "cid:ii_old@x").unwrap(),
            Some(("image/png".to_string(), b"IMG".to_vec()))
        );
        let old_table: Option<i64> = db
            .conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE name = 'attachments_blob'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(old_table, None);
        assert_eq!(db.load_mailboxes().unwrap().len(), 1);

        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 4);
        let receipt = threads.iter().find(|t| t.id == "acc::mid:a@x").unwrap();
        assert_eq!(receipt.messages.len(), 3);
        assert!(receipt.messages.iter().all(|m| m.reply_to.is_empty()));
        assert_eq!(receipt.messages[0].attachments[0].content_id, None);
        assert!(receipt.in_folder(FolderRole::Inbox) && receipt.in_folder(FolderRole::Sent));
        drop(threads);
        drop(db);

        // Idempotent: reopening changes nothing.
        let mut db = MailDb::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        // Bcc and the typed draft text are new columns, empty for old rows.
        let bcc: String = db
            .conn
            .query_row("SELECT bcc_json FROM messages WHERE id = 'draft:acc:5'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(bcc, "[]");
        assert_eq!(key_of(&db, "local:acc:350"), "mid:a@x");
        assert_eq!(db.load_threads().unwrap().len(), 4);

        // New mail threads against migrated rows; local rows get fresh uids.
        db.upsert_parsed_email(&inbox(9, &[("Message-ID", "<e@x>"), ("In-Reply-To", "<b@x>")], 9))
            .unwrap();
        assert_eq!(key_of(&db, &row(9)), "mid:b@x");
        let me = Address::from_email("me@example.com");
        db.record_local_sent(ACC, me.clone(), Vec::new(), "x", "y", None, None).unwrap();
        db.record_local_sent(ACC, me, Vec::new(), "x", "y", None, None).unwrap();
    }

    #[test]
    fn move_can_be_undone_from_row_states() {
        let tmp = TempDir::new("undo-move");
        let mut db = tmp.db();
        db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>")], 20)).unwrap();
        let thread_id = db.load_threads().unwrap()[0].id.clone();
        let before = db.thread_row_states(&thread_id).unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].folder, FolderRole::Inbox);
        assert!(before[0].unread);

        db.move_thread_folder(
            &thread_id,
            &FolderSelection::Role(FolderRole::Inbox),
            FolderRole::Archive,
            false,
        )
        .unwrap();
        let moved = db.thread_row_states(&thread_id).unwrap();
        assert_eq!(moved[0].folder, FolderRole::Archive);
        assert!(!moved[0].unread);

        db.restore_row_states(&before).unwrap();
        assert_eq!(db.thread_row_states(&thread_id).unwrap(), before);
    }

    #[test]
    fn mailbox_rename_and_remove_follow_children_and_messages() {
        let tmp = TempDir::new("mailbox-ops");
        let mut db = tmp.db();
        let mk = |name: &str| MailboxInfo {
            account_id: ACC.to_string(),
            name: name.to_string(),
            delimiter: Some("/".to_string()),
            role: None,
            unread_count: 0,
        };
        db.add_mailbox(&mk("Work")).unwrap();
        db.add_mailbox(&mk("Work/Alpha")).unwrap();
        db.add_mailbox(&mk("Workshop")).unwrap();
        // Adding a known mailbox again changes nothing.
        db.add_mailbox(&mk("Work")).unwrap();
        assert_eq!(db.load_mailboxes().unwrap().len(), 3);

        let email = mail("Work/Alpha", FolderRole::Custom, 7, &[("Message-ID", "<w@x>")], 20);
        db.upsert_parsed_email(&email).unwrap();

        db.rename_mailbox(ACC, "Work", "Jobs", Some("/")).unwrap();
        let names: Vec<String> = db.load_mailboxes().unwrap().into_iter().map(|m| m.name).collect();
        assert_eq!(names, vec!["Jobs", "Jobs/Alpha", "Workshop"]);
        let mailbox: String = db
            .conn
            .query_row("SELECT imap_mailbox FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mailbox, "Jobs/Alpha");

        db.remove_mailbox(ACC, "Jobs", Some("/")).unwrap();
        let names: Vec<String> = db.load_mailboxes().unwrap().into_iter().map(|m| m.name).collect();
        assert_eq!(names, vec!["Workshop"]);
        assert!(db.load_threads().unwrap().is_empty());
    }

    #[test]
    fn migration_7_adds_the_queue_of_changes_for_the_server() {
        let tmp = TempDir::new("migrate-v7");
        let path = tmp.0.join("mail.db");
        {
            let mut db = tmp.db();
            db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>")], 20))
                .unwrap();
            // Back to how version 6 left a cache.
            db.conn
                .execute_batch("DROP TABLE pending_ops; PRAGMA user_version = 6;")
                .unwrap();
        }
        // Filament MCP and bug reports wait for the app to migrate it.
        let err = MailDb::open_read_only(&path).err().unwrap().to_string();
        assert!(err.contains("schema version 6"), "{err}");

        let db = MailDb::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        assert_eq!(db.load_threads().unwrap().len(), 1);
        let cmd = crate::ImapCommand::MarkAllRead {
            mailbox: "INBOX".into(),
        };
        db.enqueue_op(ACC, &cmd).unwrap();
        drop(db);

        let ro = MailDb::open_read_only(&path).unwrap();
        assert_eq!(ro.load_threads().unwrap().len(), 1);
        assert_eq!(ro.pending_op_count(ACC).unwrap(), 1);
        drop(ro);
        // Reopening changes nothing.
        let db = MailDb::open(&path).unwrap();
        assert_eq!(db.pending_ops(ACC).unwrap()[0].cmd, cmd);
    }

    #[test]
    fn migration_10_adds_the_outbox_and_snoozed_conversations() {
        let tmp = TempDir::new("migrate-v10");
        let path = tmp.0.join("mail.db");
        {
            let mut db = tmp.db();
            db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>")], 20))
                .unwrap();
            // Back to how version 9 left a cache.
            db.conn
                .execute_batch("DROP TABLE outbox; DROP TABLE snoozed; PRAGMA user_version = 9;")
                .unwrap();
        }
        let err = MailDb::open_read_only(&path).err().unwrap().to_string();
        assert!(err.contains("schema version 9"), "{err}");

        let db = MailDb::open(&path).unwrap();
        assert!(db.schema_version().unwrap() >= 10);
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 1);
        db.snooze(&threads[0], 5000, 100).unwrap();
        let msg = crate::outbox::NewOutboxMessage {
            account_id: ACC.into(),
            message_id: "m@x".into(),
            raw: b"Subject: x\r\n\r\nbody".to_vec(),
            sent_copy: None,
            envelope_from: "me@x".into(),
            recipients: vec!["you@x".into()],
            draft: Default::default(),
            send_at: None,
        };
        db.outbox_add(&msg, 1).unwrap();
        drop(db);

        // Filament MCP and bug reports open it once the app has.
        let ro = MailDb::open_read_only(&path).unwrap();
        assert_eq!(ro.load_threads().unwrap().len(), 1);
        drop(ro);
        let db = MailDb::open(&path).unwrap();
        assert_eq!(db.snoozes().unwrap().len(), 1);
        assert_eq!(db.outbox_count().unwrap(), 1);
    }

    #[test]
    fn migration_11_keeps_where_mail_was_delivered() {
        let tmp = TempDir::new("migrate-v11");
        let path = tmp.0.join("mail.db");
        {
            let mut db = tmp.db();
            db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>")], 20))
                .unwrap();
            // Back to how version 10 left a cache.
            db.conn
                .execute_batch(
                    "ALTER TABLE messages DROP COLUMN delivered_to; PRAGMA user_version = 10;",
                )
                .unwrap();
        }
        // Filament MCP and bug reports wait for the app to migrate it.
        let err = MailDb::open_read_only(&path).err().unwrap().to_string();
        assert!(err.contains("schema version 10"), "{err}");

        let mut steps = Vec::new();
        let mut db =
            MailDb::open_with_progress(&path, &mut |step, of| steps.push((step, of))).unwrap();
        assert_eq!(steps, [(1, 1)], "one step to go");
        assert_eq!(db.schema_version().unwrap(), 11);
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 1, "cached mail survives");
        assert!(
            threads[0].messages[0].delivered_to.is_empty(),
            "old rows have none"
        );

        // A message synced from now on keeps where it was delivered, in header
        // order, and a re-sync updates it.
        let forwarded = inbox(
            2,
            &[
                ("Message-ID", "<b@x>"),
                ("Delivered-To", "me@example.com"),
                ("Delivered-To", "alias@example.com"),
            ],
            21,
        );
        db.upsert_parsed_email(&forwarded).unwrap();
        let delivered = |db: &MailDb| {
            db.load_threads()
                .unwrap()
                .into_iter()
                .flat_map(|t| t.messages)
                .find(|m| m.id == row(2))
                .unwrap()
                .delivered_to
        };
        assert_eq!(delivered(&db), ["me@example.com", "alias@example.com"]);
        let stored: Option<String> = db
            .conn
            .query_row(
                "SELECT delivered_to FROM messages WHERE id = ?1",
                [row(1)],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, None, "NULL where there is none");
        db.upsert_parsed_email(&inbox(2, &[("Message-ID", "<b@x>")], 21))
            .unwrap();
        assert!(delivered(&db).is_empty(), "a re-sync replaces it");
        db.upsert_parsed_email(&forwarded).unwrap();
        drop(db);

        // Filament MCP and bug reports open it once the app has, and reopening
        // changes nothing.
        let ro = MailDb::open_read_only(&path).unwrap();
        assert_eq!(ro.load_threads().unwrap().len(), 2);
        drop(ro);
        let mut steps = Vec::new();
        let db = MailDb::open_with_progress(&path, &mut |step, of| steps.push((step, of))).unwrap();
        assert!(steps.is_empty(), "nothing left to migrate");
        assert_eq!(delivered(&db), ["me@example.com", "alias@example.com"]);
    }

    #[test]
    fn opening_reports_each_migration_and_skips_what_another_connection_did() {
        let tmp = TempDir::new("migrate-steps");
        let path = tmp.0.join("mail.db");
        let mut steps = Vec::new();
        drop(MailDb::open_with_progress(&path, &mut |step, of| steps.push((step, of))).unwrap());
        let all = MIGRATIONS.len();
        assert_eq!(
            steps,
            (1..=all).map(|s| (s, all)).collect::<Vec<_>>(),
            "a new cache runs them all"
        );

        // Back to version 9; another connection then updates it while this one is
        // between reading the version and taking the lock.
        {
            let db = MailDb::open(&path).unwrap();
            db.conn
                .execute_batch(
                    "DROP TABLE outbox; DROP TABLE snoozed;
                     ALTER TABLE messages DROP COLUMN delivered_to;
                     PRAGMA user_version = 9;",
                )
                .unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let db = MailDb { conn };
        let mut steps = Vec::new();
        db.run_migrations(&mut |step, of| {
            steps.push((step, of));
            if step == 1 {
                drop(MailDb::open(&path).unwrap());
            }
        })
        .unwrap();
        assert_eq!(steps, [(1, 2), (2, 2)]);
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        assert_eq!(db.outbox_count().unwrap(), 0);
    }

    #[test]
    fn a_snooze_follows_its_conversation_when_threads_merge() {
        let tmp = TempDir::new("snooze-rekey");
        let mut db = tmp.db();
        // Two conversations: {c} and {e, a reply to d, which is missing}.
        db.upsert_parsed_email(&inbox(3, &[("Message-ID", "<c@x>")], 3))
            .unwrap();
        db.upsert_parsed_email(&inbox(5, &[("Message-ID", "<e@x>"), ("In-Reply-To", "<d@x>")], 5))
            .unwrap();
        let replies = db
            .load_threads()
            .unwrap()
            .into_iter()
            .find(|t| t.id != format!("{ACC}::mid:c@x"))
            .unwrap();
        db.snooze(&replies, 5000, 100).unwrap();
        // d answers c and is e's parent: the conversations merge into c's.
        db.upsert_parsed_email(&inbox(4, &[("Message-ID", "<d@x>"), ("In-Reply-To", "<c@x>")], 4))
            .unwrap();
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 1);
        let snoozes = db.snoozes().unwrap();
        assert_eq!(snoozes.len(), 1);
        assert_eq!(snoozes[0].thread_id, threads[0].id);
    }

    /// Rewrites the full-text index the way version 7 kept it: no recipients, and
    /// attachment names appended to the body.
    fn back_to_v7_index(db: &MailDb) {
        db.conn
            .execute_batch(
                "CREATE TABLE fts_copy AS
                    SELECT msg_id, thread_id, subject, sender, body_text, attachments FROM messages_fts;
                 DROP TABLE messages_fts;
                 CREATE VIRTUAL TABLE messages_fts USING fts5(msg_id UNINDEXED, thread_id UNINDEXED,
                    subject, sender, body_text);
                 INSERT INTO messages_fts SELECT msg_id, thread_id, subject, sender,
                    trim(body_text || ' ' || coalesce(replace(attachments, char(10), ' '), ''))
                    FROM fts_copy;
                 DROP TABLE fts_copy;
                 PRAGMA user_version = 7;",
            )
            .unwrap();
    }

    fn search_rows(db: &MailDb, query: &str) -> BTreeSet<String> {
        let now: jiff::Zoned = "2026-12-03T12:00:00+00:00[UTC]".parse().unwrap();
        let q = SearchQuery::parse(query, &now);
        let hits = db.search_index(&q).unwrap();
        let mut ids: BTreeSet<String> = match hits.include {
            Some(ids) => ids.into_iter().collect(),
            None => db
                .conn
                .prepare("SELECT id FROM messages")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect(),
        };
        ids.retain(|id| !hits.exclude.contains(id));
        ids
    }

    #[test]
    fn migration_8_indexes_recipients_and_attachment_names() {
        let tmp = TempDir::new("migrate-v8");
        let path = tmp.0.join("mail.db");
        {
            let mut db = tmp.db();
            db.upsert_parsed_email(&inbox(
                1,
                &[
                    ("Message-ID", "<a@x>"),
                    ("Subject", "Budget"),
                    ("Cc", "Priya Shah <priya@northwind.example>"),
                ],
                20,
            ))
            .unwrap();
            db.upsert_parsed_email(&multipart_with_inline(2)).unwrap();
            // A row whose recipients were never valid JSON must not stop the migration.
            db.upsert_parsed_email(&inbox(3, &[("Message-ID", "<c@x>")], 21))
                .unwrap();
            db.conn
                .execute(
                    "UPDATE messages SET to_json = 'oops', cc_json = '\"x\"' WHERE imap_uid = 3",
                    [],
                )
                .unwrap();
            back_to_v7_index(&db);
            assert!(
                search_rows(&db, "priya").is_empty(),
                "version 7 has no recipients"
            );
        }
        // Filament MCP and bug reports wait for the app to migrate it.
        let err = MailDb::open_read_only(&path).err().unwrap().to_string();
        assert!(err.contains("schema version 7"), "{err}");

        let db = MailDb::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        let fts_row = |id: &str| -> (String, Option<String>, String) {
            db.conn
                .query_row(
                    "SELECT recipients, attachments, body_text FROM messages_fts WHERE msg_id = ?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get(1)?,
                            r.get(2)?,
                        ))
                    },
                )
                .unwrap()
        };
        let (recipients, attachments, body) = fts_row(&row(1));
        assert_eq!(
            recipients,
            "me@example.com, Priya Shah <priya@northwind.example>"
        );
        assert_eq!(attachments, None);
        assert_eq!(body, "body 1");
        let (_, attachments, _) = fts_row("acc:INBOX:2");
        assert_eq!(
            attachments.as_deref(),
            Some("image.png\nimage.png\nreport.pdf")
        );
        assert_eq!(fts_row(&row(3)).0, "", "bad JSON indexes no recipients");

        assert_eq!(search_rows(&db, "to:priya"), BTreeSet::from([row(1)]));
        assert_eq!(search_rows(&db, "priya budget"), BTreeSet::from([row(1)]));
        assert_eq!(
            search_rows(&db, "filename:report"),
            BTreeSet::from(["acc:INBOX:2".to_string()])
        );
        assert_eq!(search_rows(&db, "from:priya"), BTreeSet::new());
        drop(db);

        // Reopening changes nothing, and the cache opens read-only again.
        let db = MailDb::open(&path).unwrap();
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM messages_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 3);
        drop(db);
        let ro = MailDb::open_read_only(&path).unwrap();
        assert_eq!(ro.load_threads().unwrap().len(), 3);
    }

    #[test]
    fn migration_9_keeps_list_unsubscribe_headers_and_unsubscribed_senders() {
        let tmp = TempDir::new("migrate-v9");
        let path = tmp.0.join("mail.db");
        {
            let mut db = tmp.db();
            db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>")], 20)).unwrap();
            // Back to how version 8 left a cache.
            db.conn
                .execute_batch(
                    "DROP TABLE unsubscribed_senders;
                     ALTER TABLE messages DROP COLUMN unsubscribe_json;
                     PRAGMA user_version = 8;",
                )
                .unwrap();
        }
        // Filament MCP and bug reports wait for the app to migrate it.
        let err = MailDb::open_read_only(&path).err().unwrap().to_string();
        assert!(err.contains("schema version 8"), "{err}");

        let mut db = MailDb::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        let threads = db.load_threads().unwrap();
        assert_eq!(threads.len(), 1, "cached mail survives");
        assert_eq!(threads[0].messages[0].unsubscribe, None, "old rows have no list headers");

        // A message synced from now on keeps them, and a re-sync updates them.
        let with_list = inbox(
            2,
            &[
                ("Message-ID", "<b@x>"),
                ("List-Unsubscribe", "<https://list.example/u/1>"),
                ("List-Unsubscribe-Post", "List-Unsubscribe=One-Click"),
            ],
            21,
        );
        db.upsert_parsed_email(&with_list).unwrap();
        let unsub = |db: &MailDb| {
            db.load_threads()
                .unwrap()
                .into_iter()
                .flat_map(|t| t.messages)
                .find(|m| m.id == row(2))
                .unwrap()
                .unsubscribe
        };
        let got = unsub(&db).expect("kept with the message");
        assert_eq!(got.uris, ["https://list.example/u/1"]);
        assert!(got.one_click);
        db.upsert_parsed_email(&inbox(2, &[("Message-ID", "<b@x>")], 21)).unwrap();
        assert_eq!(unsub(&db), None, "a re-sync replaces it");

        assert!(db.unsubscribed_senders().unwrap().is_empty());
        db.mark_unsubscribed(ACC, "News@Harbor.example").unwrap();
        db.mark_unsubscribed(ACC, "news@harbor.example").unwrap();
        assert_eq!(
            db.unsubscribed_senders().unwrap(),
            HashSet::from([(ACC.to_string(), "news@harbor.example".to_string())])
        );
        drop(db);

        // Reopening changes nothing, and the cache opens read-only again.
        let db = MailDb::open(&path).unwrap();
        assert_eq!(db.unsubscribed_senders().unwrap().len(), 1);
        drop(db);
        let ro = MailDb::open_read_only(&path).unwrap();
        assert_eq!(ro.load_threads().unwrap().len(), 2);
    }

    #[test]
    fn search_finds_recipients_attachments_phrases_and_leaves_out_exclusions() {
        let tmp = TempDir::new("search");
        let mut db = tmp.db();
        let mail_with = |uid: u32, headers: &[(&str, &str)], body: &str| {
            let mut raw = String::new();
            for (name, value) in headers {
                raw.push_str(&format!("{name}: {value}\r\n"));
            }
            raw.push_str(&format!(
                "Message-ID: <m{uid}@x>\r\nDate: 0{uid} Nov 2026 10:00:00 +0000\r\n\r\n{body}\r\n"
            ));
            parse_rfc822(
                raw.as_bytes(),
                ACC,
                FolderRole::Inbox,
                "INBOX",
                uid,
                true,
                false,
            )
        };
        db.upsert_parsed_email(&mail_with(
            1,
            &[
                ("From", "Alex Moreno <alex@northwind.example>"),
                ("To", "Priya Shah <priya@northwind.example>"),
                ("Subject", "Q4 planning notes"),
            ],
            "The budget review moved to Friday.",
        ))
        .unwrap();
        db.upsert_parsed_email(&mail_with(
            2,
            &[
                ("From", "Priya Shah <priya@northwind.example>"),
                ("To", "alex@northwind.example"),
                ("Subject", "Re: Q4 planning notes"),
            ],
            "Friday works. Newsletter attached.",
        ))
        .unwrap();
        db.upsert_parsed_email(&mail_with(
            3,
            &[
                ("From", "news@harbor.example"),
                ("To", "jordan@northwind.example"),
                ("Bcc", "sam@northwind.example"),
                ("Subject", "Harbor Weekly"),
            ],
            "Events for late November: the night market.",
        ))
        .unwrap();
        db.upsert_parsed_email(&multipart_with_inline(4)).unwrap();
        let ids = |uids: &[u32]| -> BTreeSet<String> { uids.iter().map(|&u| row(u)).collect() };

        assert_eq!(search_rows(&db, "to:priya"), ids(&[1]));
        assert_eq!(
            search_rows(&db, "priya"),
            ids(&[1, 2]),
            "free words find recipients and senders"
        );
        assert_eq!(
            search_rows(&db, "to:sam"),
            ids(&[3]),
            "Bcc of mail we wrote"
        );
        assert_eq!(search_rows(&db, "from:alex@northwind.example"), ids(&[1]));
        assert_eq!(search_rows(&db, "from:alex"), ids(&[1]));
        assert_eq!(search_rows(&db, "subject:planning -subject:re"), ids(&[1]));
        assert_eq!(search_rows(&db, "\"night market\""), ids(&[3]));
        assert_eq!(search_rows(&db, "\"market night\""), ids(&[]));
        assert_eq!(search_rows(&db, "friday -newsletter"), ids(&[1]));
        assert_eq!(search_rows(&db, "-friday -report"), ids(&[3]));
        assert_eq!(search_rows(&db, "filename:report.pdf"), ids(&[4]));
        assert_eq!(
            search_rows(&db, "report"),
            ids(&[4]),
            "free words find attachment names"
        );
        assert_eq!(search_rows(&db, "filename:planning"), ids(&[]));
        // What used to become `"fromalex"*` and find nothing.
        assert_eq!(
            fts_match_expr("from:alex").as_deref(),
            Some("(\"from:alex\"*)")
        );
        assert_eq!(search_rows(&db, "\"from:alex\""), ids(&[]));
    }

    /// Times migration 8 on a cache of 50 000 messages:
    /// `cargo test -p mail-core migration_8_on_a_large_cache -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn migration_8_on_a_large_cache() {
        let tmp = TempDir::new("migrate-v8-large");
        let path = tmp.0.join("mail.db");
        let n = 50_000;
        {
            let db = tmp.db();
            back_to_v7_index(&db);
            let tx = db.conn.unchecked_transaction().unwrap();
            let words = [
                "budget",
                "review",
                "friday",
                "market",
                "planning",
                "invoice",
                "harbor",
                "draft",
                "notes",
                "shipping",
                "order",
                "renovation",
                "kickoff",
                "design",
                "visitor",
                "guide",
            ];
            // A vocabulary of some 30 000 words with a long tail, like real mail.
            let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
            let mut next = move || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            for i in 0..n {
                let mut body = String::new();
                // About 2 KB of text per message, like a typical mail body.
                while body.len() < 2000 {
                    let r = next();
                    if r % 4 == 0 {
                        body.push_str(words[(r >> 8) as usize % words.len()]);
                    } else {
                        let rank = ((r >> 8) % 30_000).pow(2) / 30_000;
                        body.push_str(&format!("w{rank:x}q"));
                    }
                    body.push_str(if r % 13 == 0 { ".\n" } else { " " });
                }
                let id = format!("acc:INBOX:{i}");
                tx.execute(
                    "INSERT INTO messages (id, account_id, folder, imap_mailbox, imap_uid, thread_key,
                        subject, snippet, from_json, to_json, cc_json, timestamp, sort_epoch, unread,
                        flagged, body_blocks_json, has_remote_images, attachments_json)
                     VALUES (?1, 'acc', 'inbox', 'INBOX', ?2, ?3, ?4, '', ?5, ?6, ?7, '', ?2, 0, 0, '[]', 0, ?8)",
                    params![
                        id,
                        i as i64,
                        format!("mid:{i}@x"),
                        format!("Message {i} about {}", words[i % words.len()]),
                        format!("{{\"name\":\"Sender {i}\",\"email\":\"s{i}@example.com\"}}"),
                        format!("[{{\"name\":\"Priya {i}\",\"email\":\"p{i}@example.com\"}},{{\"name\":null,\"email\":\"me@example.com\"}}]"),
                        if i % 3 == 0 { "[{\"name\":\"Sam\",\"email\":\"sam@example.com\"}]" } else { "[]" },
                        if i % 5 == 0 {
                            format!("[{{\"filename\":\"report-{i}.pdf\",\"mime_type\":\"application/pdf\",\"size_bytes\":3}}]")
                        } else {
                            "[]".to_string()
                        },
                    ],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO messages_fts VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        id,
                        format!("acc::mid:{i}@x"),
                        format!("Message {i}"),
                        format!("Sender {i} <s{i}@example.com>"),
                        body
                    ],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let start = std::time::Instant::now();
        let db = MailDb::open(&path).unwrap();
        let took = start.elapsed();
        eprintln!("migration 8 over {n} messages took {took:?}");
        assert_eq!(db.schema_version().unwrap(), latest_schema_version());
        let start = std::time::Instant::now();
        let found = search_rows(&db, "to:priya filename:report");
        eprintln!("searching took {:?}", start.elapsed());
        assert_eq!(found.len(), n / 5);
    }

    #[test]
    fn fresh_db_reaches_latest_schema() {
        let tmp = TempDir::new("fresh");
        let db = tmp.db();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.last().unwrap().0);
        assert!(db.load_threads().unwrap().is_empty());
    }

    #[test]
    fn timestamps_are_formatted_at_load() {
        let tmp = TempDir::new("ts");
        let mut db = tmp.db();
        db.upsert_parsed_email(&inbox(1, &[("Message-ID", "<a@x>")], 20)).unwrap();
        db.upsert_parsed_email(&inbox(2, &[("Message-ID", "<b@x>"), ("In-Reply-To", "<a@x>")], 26))
            .unwrap();
        let tz = jiff::tz::TimeZone::fixed(jiff::tz::offset(2));
        let now = jiff::civil::date(2026, 11, 26)
            .at(18, 0, 0, 0)
            .to_zoned(tz)
            .unwrap();
        let threads = db.load_threads_at(&now).unwrap();
        let t = &threads[0];
        // 10:00 UTC is 12:00 at +02:00.
        assert_eq!(t.last_timestamp, "12:00");
        assert_eq!(t.messages[0].timestamp, "Fri 12:00");
        assert_eq!(t.messages[1].timestamp, "12:00");
    }

    #[test]
    fn downloads_never_overwrite() {
        let tmp = TempDir::new("dl");
        let a = write_new_file(&tmp.0, "report.pdf", b"1").unwrap();
        let b = write_new_file(&tmp.0, "report.pdf", b"2").unwrap();
        let c = write_new_file(&tmp.0, "report.pdf", b"3").unwrap();
        let d = write_new_file(&tmp.0, "README", b"4").unwrap();
        let e = write_new_file(&tmp.0, "README", b"5").unwrap();
        assert_eq!(a.file_name().unwrap(), "report.pdf");
        assert_eq!(b.file_name().unwrap(), "report (1).pdf");
        assert_eq!(c.file_name().unwrap(), "report (2).pdf");
        assert_eq!(d.file_name().unwrap(), "README");
        assert_eq!(e.file_name().unwrap(), "README (1)");
        assert_eq!(std::fs::read(&a).unwrap(), b"1");
        assert_eq!(sanitize_filename(".."), "attachment.bin");
        assert_eq!(sanitize_filename("a b/c.txt"), "a_b_c.txt");
    }

    #[test]
    fn download_dir_resolution() {
        let tmp = TempDir::new("xdg");
        let home = tmp.0.join("home");
        let config = tmp.0.join("config");
        std::fs::create_dir_all(&config).unwrap();

        // No env, no user-dirs: $HOME/Downloads.
        assert_eq!(
            resolve_download_dir(None, Some(home.clone()), Some(config.clone())),
            home.join("Downloads")
        );
        // user-dirs.dirs entry, with $HOME expansion.
        std::fs::write(
            config.join("user-dirs.dirs"),
            "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/Herunterladen\"\n",
        )
        .unwrap();
        assert_eq!(
            resolve_download_dir(None, Some(home.clone()), Some(config.clone())),
            home.join("Herunterladen")
        );
        // The environment wins.
        assert_eq!(
            resolve_download_dir(
                Some(OsString::from("/srv/dl")),
                Some(home.clone()),
                Some(config.clone())
            ),
            PathBuf::from("/srv/dl")
        );
        // Relative values are ignored.
        assert_eq!(
            resolve_download_dir(Some(OsString::from("dl")), Some(home.clone()), None),
            home.join("Downloads")
        );
    }

    #[test]
    fn attachment_part_index_save_as_and_local_sent_draft_persistence() {
        let tmp = TempDir::new("att-parts");
        let mut db = tmp.db();
        let raw = "Message-ID: <dup@example.com>\r\n\
From: Alice <alice@example.com>\r\n\
To: me@example.com\r\n\
Subject: Two images\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"o\"\r\n\
\r\n\
--o\r\n\
Content-Type: multipart/related; boundary=\"r\"\r\n\
\r\n\
--r\r\n\
Content-Type: text/html\r\n\
\r\n\
<img src=\"cid:inline1\">\r\n\
--r\r\n\
Content-Type: image/png\r\n\
Content-Disposition: inline; filename=\"image.png\"\r\n\
Content-ID: <inline1>\r\n\
\r\n\
INLINE-DATA\r\n\
--r--\r\n\
--o\r\n\
Content-Type: image/png\r\n\
Content-Disposition: attachment; filename=\"image.png\"\r\n\
\r\n\
ATTACHED-DATA\r\n\
--o--\r\n";
        let parsed = parse_rfc822(raw.as_bytes(), ACC, FolderRole::Inbox, "INBOX", 10, false, false);
        db.upsert_parsed_email(&parsed).unwrap();
        let id = row(10);

        // Part 1 is the non-inline attachment sharing the filename "image.png".
        let (_, _, bytes) = db.load_attachment_by_index(&id, 1).unwrap().unwrap();
        assert_eq!(bytes, b"ATTACHED-DATA");

        // Save As writes the exact part to a chosen destination.
        let dest = tmp.0.join("nested").join("chosen.png");
        db.save_attachment_part_to_path(&id, Some(1), "image.png", &dest)
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"ATTACHED-DATA");

        // Local sent and local draft persist their attachments and index filenames in FTS.
        let att = ParsedAttachment {
            meta: Attachment {
                filename: "quarterly-plan.xlsx".to_string(),
                mime_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
                    .to_string(),
                size_bytes: 5,
                content_id: None,
                inline: false,
            },
            bytes: b"XLSX!".to_vec(),
        };
        let me = Address::from_email("me@example.com");
        let sent_id = db
            .record_local_sent_with_attachments(
                ACC,
                me.clone(),
                vec![Address::from_email("bob@example.com")],
                "Numbers",
                "",
                None,
                Some("sent-att@example.com"),
                vec![att.clone()],
            )
            .unwrap();
        let draft_id = db
            .record_local_draft_with_attachments(
                ACC,
                me,
                vec![Address::from_email("bob@example.com")],
                Vec::new(),
                "WIP",
                "",
                vec![att],
            )
            .unwrap();

        let (_, _, sent_bytes) = db.load_attachment_by_index(&sent_id, 0).unwrap().unwrap();
        assert_eq!(sent_bytes, b"XLSX!");
        let (_, _, draft_bytes) = db.load_attachment_by_index(&draft_id, 0).unwrap().unwrap();
        assert_eq!(draft_bytes, b"XLSX!");

        let hits = db.search_fts_thread_ids("quarterly").unwrap();
        assert!(hits.len() >= 2, "expected sent and draft hits, got {hits:?}");
    }
}
