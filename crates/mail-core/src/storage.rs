use crate::mime::ParsedEmail;
use crate::model::{Address, Attachment, BodyBlock, FolderRole, MailboxInfo, Message, Thread};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct MailDb {
    conn: Connection,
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

    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    fn init_schema(&self) -> anyhow::Result<()> {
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

            CREATE TABLE IF NOT EXISTS attachments_blob (
                message_id TEXT NOT NULL,
                filename TEXT NOT NULL,
                mime_type TEXT NOT NULL,
                data BLOB NOT NULL,
                PRIMARY KEY(message_id, filename)
            );

            CREATE TABLE IF NOT EXISTS mailboxes (
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                delimiter TEXT,
                role TEXT,
                PRIMARY KEY(account_id, name)
            );",
        )?;
        Ok(())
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

    pub fn upsert_parsed_email(&mut self, email: &ParsedEmail) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;

        let from_json = serde_json::to_string(&email.from)?;
        let to_json = serde_json::to_string(&email.to)?;
        let cc_json = serde_json::to_string(&email.cc)?;
        let blocks_json = serde_json::to_string(&email.body_blocks)?;
        let att_metas: Vec<Attachment> = email.attachments.iter().map(|a| a.meta.clone()).collect();
        let att_json = serde_json::to_string(&att_metas)?;

        tx.execute(
            "INSERT INTO messages (
                id, account_id, folder, imap_mailbox, imap_uid,
                message_id, in_reply_to, references_hdr, thread_key,
                subject, snippet, from_json, to_json, cc_json,
                timestamp, sort_epoch, unread, flagged,
                body_blocks_json, raw_html, has_remote_images, attachments_json
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14,
                ?15, ?16, ?17, ?18,
                ?19, ?20, ?21, ?22
            )
            ON CONFLICT(id) DO UPDATE SET
                folder = excluded.folder,
                unread = excluded.unread,
                flagged = excluded.flagged,
                subject = excluded.subject,
                snippet = excluded.snippet,
                body_blocks_json = excluded.body_blocks_json,
                raw_html = excluded.raw_html,
                has_remote_images = excluded.has_remote_images,
                attachments_json = excluded.attachments_json",
            params![
                email.id,
                email.account_id,
                email.folder.as_db_str(),
                email.imap_mailbox,
                email.imap_uid as i64,
                email.message_id,
                email.in_reply_to,
                email.references_hdr,
                email.thread_key,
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
            ],
        )?;

        let thread_id = format!("{}::{}", email.account_id, email.thread_key);
        let body_text = flatten_blocks_for_fts(&email.body_blocks);
        let sender = email.from.display_full();

        tx.execute(
            "DELETE FROM messages_fts WHERE msg_id = ?1",
            params![email.id],
        )?;
        tx.execute(
            "INSERT INTO messages_fts (msg_id, thread_id, subject, sender, body_text)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![email.id, thread_id, email.subject, sender, body_text],
        )?;

        for att in &email.attachments {
            tx.execute(
                "INSERT INTO attachments_blob (message_id, filename, mime_type, data)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(message_id, filename) DO UPDATE SET
                    mime_type = excluded.mime_type,
                    data = excluded.data",
                params![email.id, att.meta.filename, att.meta.mime_type, att.bytes],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn load_threads(&self) -> anyhow::Result<Vec<Thread>> {
        let mut stmt = self.conn.prepare(
            "SELECT
                id, account_id, folder, imap_mailbox, imap_uid, message_id,
                thread_key, subject, snippet, from_json, to_json, cc_json,
                timestamp, sort_epoch, unread, flagged,
                body_blocks_json, raw_html, has_remote_images, attachments_json
             FROM messages
             ORDER BY sort_epoch ASC, imap_uid ASC",
        )?;

        struct RowAcc {
            account_id: String,
            folder: FolderRole,
            imap_mailbox: Option<String>,
            subject: String,
            snippet: String,
            last_timestamp: String,
            latest_epoch: i64,
            unread: bool,
            flagged: bool,
            messages: Vec<Message>,
        }

        let mut grouped: BTreeMap<String, RowAcc> = BTreeMap::new();
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let account_id: String = row.get(1)?;
            let folder_str: String = row.get(2)?;
            let imap_mailbox: String = row.get(3)?;
            let imap_uid_i64: i64 = row.get(4)?;
            let message_id: Option<String> = row.get(5)?;
            let thread_key: String = row.get(6)?;
            let subject: String = row.get(7)?;
            let snippet: String = row.get(8)?;
            let from_json: String = row.get(9)?;
            let to_json: String = row.get(10)?;
            let cc_json: String = row.get(11)?;
            let timestamp: String = row.get(12)?;
            let sort_epoch: i64 = row.get(13)?;
            let unread_i: i64 = row.get(14)?;
            let flagged_i: i64 = row.get(15)?;
            let blocks_json: String = row.get(16)?;
            let raw_html: Option<String> = row.get(17)?;
            let raw_html = raw_html.filter(|h| !crate::mime::is_synthetic_plain_html(h));
            let has_remote_i: i64 = row.get(18)?;
            let has_remote_images = raw_html.is_some() && has_remote_i != 0;
            let att_json: String = row.get(19)?;

            Ok((
                id,
                account_id,
                FolderRole::from_db_str(&folder_str),
                imap_mailbox,
                u32::try_from(imap_uid_i64).ok(),
                message_id,
                thread_key,
                subject,
                snippet,
                from_json,
                to_json,
                cc_json,
                timestamp,
                sort_epoch,
                unread_i != 0,
                flagged_i != 0,
                blocks_json,
                raw_html,
                has_remote_images,
                att_json,
            ))
        })?;

        for r in rows {
            let (
                id,
                account_id,
                folder,
                imap_mailbox,
                imap_uid,
                message_id,
                thread_key,
                subject,
                snippet,
                from_json,
                to_json,
                cc_json,
                timestamp,
                sort_epoch,
                unread,
                flagged,
                blocks_json,
                raw_html,
                has_remote_images,
                att_json,
            ) = r?;

            let from: Address = serde_json::from_str(&from_json)
                .unwrap_or_else(|_| Address::from_email("unknown@unknown"));
            let to: Vec<Address> = serde_json::from_str(&to_json).unwrap_or_default();
            let cc: Vec<Address> = serde_json::from_str(&cc_json).unwrap_or_default();
            let body_blocks: Vec<BodyBlock> = serde_json::from_str(&blocks_json).unwrap_or_default();
            let attachments: Vec<Attachment> = serde_json::from_str(&att_json).unwrap_or_default();

            let msg = Message {
                id,
                from,
                to,
                cc,
                timestamp: timestamp.clone(),
                body_blocks,
                raw_html,
                has_remote_images,
                attachments,
                imap_uid: imap_uid.filter(|&u| u > 0),
                imap_mailbox: if imap_mailbox.is_empty() {
                    None
                } else {
                    Some(imap_mailbox)
                },
                message_id,
                sort_epoch,
            };

            let thread_id = format!("{account_id}::{thread_key}");
            let msg_mb = msg.imap_mailbox.clone();
            let entry = grouped.entry(thread_id).or_insert_with(|| RowAcc {
                account_id: account_id.clone(),
                folder,
                imap_mailbox: msg_mb.clone(),
                subject: subject.clone(),
                snippet: snippet.clone(),
                last_timestamp: timestamp.clone(),
                latest_epoch: sort_epoch,
                unread: false,
                flagged: false,
                messages: Vec::new(),
            });

            if sort_epoch >= entry.latest_epoch {
                entry.latest_epoch = sort_epoch;
                entry.folder = folder;
                entry.imap_mailbox = msg_mb;
                entry.subject = subject;
                if !snippet.is_empty() {
                    entry.snippet = snippet;
                }
                entry.last_timestamp = timestamp;
            }
            entry.unread |= unread;
            entry.flagged |= flagged;
            entry.messages.push(msg);
        }

        let mut threads_with_epoch: Vec<(i64, Thread)> = grouped
            .into_iter()
            .map(|(thread_id, acc)| {
                (
                    acc.latest_epoch,
                    Thread {
                        id: thread_id,
                        account_id: acc.account_id,
                        folder: acc.folder,
                        imap_mailbox: acc.imap_mailbox,
                        subject: acc.subject,
                        snippet: acc.snippet,
                        last_timestamp: acc.last_timestamp,
                        unread: acc.unread,
                        flagged: acc.flagged,
                        messages: acc.messages,
                    },
                )
            })
            .collect();

        threads_with_epoch.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(threads_with_epoch.into_iter().map(|(_, t)| t).collect())
    }

    pub fn search_fts_thread_ids(&self, query: &str) -> anyhow::Result<HashSet<String>> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|tok| {
                tok.chars()
                    .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-' || *c == '@')
                    .collect::<String>()
            })
            .filter(|t| !t.is_empty())
            .map(|t| format!("\"{t}\"*"))
            .collect();

        if terms.is_empty() {
            return Ok(HashSet::new());
        }

        let fts_expr = terms.join(" AND ");
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT thread_id FROM messages_fts WHERE messages_fts MATCH ?1")?;
        let rows = stmt.query_map(params![fts_expr], |row| row.get::<_, String>(0))?;

        let mut hits = HashSet::new();
        for row in rows {
            hits.insert(row?);
        }
        Ok(hits)
    }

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
        self.collect_imap_refs(account_id, thread_key)
    }

    pub fn move_thread_folder(
        &self,
        thread_id: &str,
        target: FolderRole,
        permanently_delete_from_trash: bool,
    ) -> anyhow::Result<Vec<(String, String, u32)>> {
        let Some((account_id, thread_key)) = thread_id.split_once("::") else {
            return Ok(Vec::new());
        };
        let refs = self.collect_imap_refs(account_id, thread_key)?;
        if permanently_delete_from_trash {
            self.conn.execute(
                "DELETE FROM messages_fts WHERE thread_id = ?1",
                params![thread_id],
            )?;
            self.conn.execute(
                "DELETE FROM messages WHERE account_id = ?1 AND thread_key = ?2",
                params![account_id, thread_key],
            )?;
        } else {
            self.conn.execute(
                "UPDATE messages SET folder = ?1, unread = 0
                 WHERE account_id = ?2 AND thread_key = ?3",
                params![target.as_db_str(), account_id, thread_key],
            )?;
        }
        Ok(refs)
    }

    fn collect_imap_refs(
        &self,
        account_id: &str,
        thread_key: &str,
    ) -> anyhow::Result<Vec<(String, String, u32)>> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, imap_mailbox, imap_uid FROM messages
             WHERE account_id = ?1 AND thread_key = ?2 AND imap_uid > 0",
        )?;
        let rows = stmt.query_map(params![account_id, thread_key], |row| {
            let acc: String = row.get(0)?;
            let mb: String = row.get(1)?;
            let uid: i64 = row.get(2)?;
            Ok((acc, mb, uid))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (acc, mb, uid_i64) = row?;
            if let Ok(uid) = u32::try_from(uid_i64)
                && !mb.is_empty()
            {
                out.push((acc, mb, uid));
            }
        }
        Ok(out)
    }

    pub fn save_attachment_to_downloads(
        &self,
        message_id: &str,
        filename: &str,
    ) -> anyhow::Result<PathBuf> {
        let bytes: Vec<u8> = self.conn.query_row(
            "SELECT data FROM attachments_blob WHERE message_id = ?1 AND filename = ?2",
            params![message_id, filename],
            |row| row.get(0),
        )?;

        let downloads = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Downloads");
        std::fs::create_dir_all(&downloads)?;

        let clean_name: String = filename
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dest = downloads.join(if clean_name.is_empty() {
            "attachment.bin"
        } else {
            &clean_name
        });
        std::fs::write(&dest, bytes)?;
        Ok(dest)
    }

    pub fn record_local_sent(
        &mut self,
        account_id: &str,
        from: Address,
        to: Vec<Address>,
        subject: &str,
        body_text: &str,
        thread_key_override: Option<&str>,
    ) -> anyhow::Result<String> {
        let now_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let id = format!("local:{account_id}:{now_epoch}");
        let thread_key = thread_key_override
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("subj:{}", crate::mime::normalize_subject(subject)));
        let snippet = body_text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .chars()
            .take(160)
            .collect::<String>();

        let email = ParsedEmail {
            id: id.clone(),
            account_id: account_id.to_string(),
            folder: FolderRole::Sent,
            imap_mailbox: String::new(),
            imap_uid: 0,
            message_id: None,
            in_reply_to: None,
            references_hdr: None,
            thread_key,
            subject: subject.to_string(),
            snippet,
            from,
            to,
            cc: Vec::new(),
            timestamp: "just now".to_string(),
            sort_epoch: now_epoch,
            unread: false,
            flagged: false,
            body_blocks: crate::mime::text_to_body_blocks(body_text),
            raw_html: None,
            has_remote_images: false,
            attachments: Vec::new(),
        };
        self.upsert_parsed_email(&email)?;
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
        let now_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let id = format!("draft:{account_id}:{now_epoch}");
        let thread_key = format!("draft:{now_epoch}");
        let snippet = body_text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .chars()
            .take(160)
            .collect::<String>();

        let email = ParsedEmail {
            id: id.clone(),
            account_id: account_id.to_string(),
            folder: FolderRole::Drafts,
            imap_mailbox: String::new(),
            imap_uid: 0,
            message_id: None,
            in_reply_to: None,
            references_hdr: None,
            thread_key,
            subject: if subject.trim().is_empty() {
                "(no subject)".to_string()
            } else {
                subject.to_string()
            },
            snippet,
            from,
            to,
            cc,
            timestamp: "draft".to_string(),
            sort_epoch: now_epoch,
            unread: false,
            flagged: false,
            body_blocks: crate::mime::text_to_body_blocks(body_text),
            raw_html: None,
            has_remote_images: false,
            attachments: Vec::new(),
        };
        self.upsert_parsed_email(&email)?;
        Ok(id)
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
            let role = role_s.as_deref().map(FolderRole::from_db_str);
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
            out.push(r?);
        }
        Ok(out)
    }

    pub fn load_attachment_bytes(
        &self,
        message_id: &str,
        filename_or_cid: &str,
    ) -> anyhow::Result<Option<(String, Vec<u8>)>> {
        let exact: Option<(String, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT mime_type, data FROM attachments_blob WHERE message_id = ?1 AND filename = ?2",
                params![message_id, filename_or_cid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if exact.is_some() {
            return Ok(exact);
        }
        let cid_head = filename_or_cid
            .split('@')
            .next()
            .unwrap_or(filename_or_cid)
            .trim();
        let like_pat = format!("%{cid_head}%");
        let fuzzy: Option<(String, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT mime_type, data FROM attachments_blob
                 WHERE message_id = ?1 AND filename LIKE ?2 LIMIT 1",
                params![message_id, like_pat],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(fuzzy)
    }

    pub fn load_all_attachments_for_message(
        &self,
        message_id: &str,
    ) -> anyhow::Result<Vec<(String, String, Vec<u8>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT filename, mime_type, data FROM attachments_blob WHERE message_id = ?1",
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
            "DELETE FROM attachments_blob WHERE message_id IN (SELECT id FROM messages WHERE account_id = ?1)",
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
        tx.commit()?;
        Ok(())
    }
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
