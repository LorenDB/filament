//! A long-lived, per-account IMAP worker.
//!
//! The UI submits [`ImapCommand`]s; one background thread per account runs
//! them over a single reused connection: it connects lazily, reconnects with
//! exponential backoff after transport failures, and logs out after a period
//! of inactivity. Consecutive flag changes are coalesced so e.g. holding `j`
//! through unread mail costs one STORE per batch instead of one login per
//! message. Failures and caveats come back as [`WorkerEvent`]s.
//!
//! IDLE is not implemented, but the shape allows it: the wait for the next
//! command in [`run_worker`] (`recv_timeout` while connected) is where a
//! future version would enter IDLE on the open connection and break out
//! when a command arrives.

use crate::config::AccountConfig;
use crate::imap_smtp::{self, ServerCaps};
use crate::model::FolderRole;
use crate::storage::MailDb;
use imap::{Connection, Session};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Work for the IMAP worker. UIDs refer to `mailbox` as cached locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImapCommand {
    /// Set absolute read/flagged state.
    SetFlags {
        mailbox: String,
        uids: Vec<u32>,
        unread: bool,
        flagged: bool,
    },
    /// Move to the server mailbox with `target` role, then update the cache
    /// (COPYUID rewrite, or drop rows so the destination sync refetches them).
    Move {
        mailbox: String,
        uids: Vec<u32>,
        target: FolderRole,
    },
    /// Move to the named server mailbox (a folder without a role), then update the
    /// cache like [`Self::Move`].
    MoveToMailbox {
        mailbox: String,
        uids: Vec<u32>,
        dest: String,
    },
    /// Permanently delete (expunging only these UIDs).
    Delete { mailbox: String, uids: Vec<u32> },
    /// Add `\Seen` to these UIDs, leaving `\Flagged` as it is.
    MarkRead { mailbox: String, uids: Vec<u32> },
    /// Add `\Seen` to every message in the mailbox, cached or not.
    MarkAllRead { mailbox: String },
    /// APPEND a sent message to the Sent mailbox with `\Seen`. When the
    /// server reports APPENDUID, the local Sent row `local_row_id` is tied to
    /// the server copy so the next sync does not duplicate it.
    AppendSent {
        raw: Vec<u8>,
        local_row_id: Option<String>,
    },
    /// Upload the newest cached draft with this Message-ID to the Drafts folder
    /// (flagged `\Draft`), tie the cached row to it, then delete the server copies
    /// of earlier revisions in `replaces` (`(mailbox, uid)`). With no cached draft
    /// left (it was sent or discarded) only the deletion happens.
    SaveDraft {
        message_id: String,
        replaces: Vec<(String, u32)>,
    },
}

impl ImapCommand {
    /// Short user-facing description, e.g. for a failure toast.
    pub fn describe(&self) -> String {
        match self {
            Self::SetFlags { uids, unread, .. } => format!(
                "mark {} message(s) {}",
                uids.len(),
                if *unread { "unread" } else { "read" }
            ),
            Self::Move { uids, target, .. } => {
                format!("move {} message(s) to {}", uids.len(), target.display_name())
            }
            Self::MoveToMailbox { uids, dest, .. } => {
                format!("move {} message(s) to {dest}", uids.len())
            }
            Self::Delete { uids, .. } => format!("delete {} message(s)", uids.len()),
            Self::MarkRead { uids, .. } => format!("mark {} message(s) read", uids.len()),
            Self::MarkAllRead { mailbox } => format!("mark everything in {mailbox} read"),
            Self::AppendSent { .. } => "save a copy to Sent".to_string(),
            Self::SaveDraft { .. } => "save a draft to the Drafts folder".to_string(),
        }
    }
}

/// Reports from a worker to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    /// A command could not be completed (after retrying transport errors).
    Failed {
        account_id: String,
        action: String,
        detail: String,
    },
    /// The command ran, but with a caveat the user should know about.
    Warning { account_id: String, detail: String },
    /// Cached rows were rewritten or removed; reload threads from the DB.
    CacheChanged { account_id: String },
    /// The account's INBOX changed on the server (new mail, flags, expunge);
    /// from an [`crate::InboxWatcher`]. The cache is untouched: sync to see it.
    InboxChanged { account_id: String },
}

/// Callback receiving worker events (called on the worker thread).
pub type EventSink = Arc<dyn Fn(WorkerEvent) + Send + Sync>;

/// Result of one successfully executed command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutcome {
    pub warning: Option<String>,
    pub cache_changed: bool,
}

/// The protocol side of a worker; [`ImapBackend`] in production, fakes in
/// tests.
pub trait WorkerBackend: Send + 'static {
    fn is_connected(&self) -> bool;
    fn connect(&mut self) -> anyhow::Result<()>;
    /// Drops the connection (logging out politely when possible).
    fn disconnect(&mut self);
    fn execute(&mut self, cmd: &ImapCommand) -> anyhow::Result<CommandOutcome>;
    /// Whether `err` means the connection is broken and a reconnect may help.
    fn is_transient(&self, err: &anyhow::Error) -> bool {
        imap_smtp::is_connection_error(err)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WorkerOptions {
    /// Log out after this long without commands.
    pub idle_disconnect: Duration,
    /// Attempts per command when failures are transient.
    pub max_attempts: u32,
    /// First reconnect delay; doubles per consecutive failure.
    pub backoff_base: Duration,
    pub backoff_max: Duration,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            idle_disconnect: Duration::from_secs(60),
            max_attempts: 3,
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
        }
    }
}

/// Handle to a running worker. Dropping it lets the worker finish what is
/// queued, log out and exit.
pub struct ImapWorker {
    account_id: String,
    tx: mpsc::Sender<ImapCommand>,
}

impl ImapWorker {
    /// Starts the production worker for `cfg`, reading the keyring
    /// credential (password, or an OAuth2 access token) on each (re)connect
    /// and updating the cache at `db_path`.
    pub fn spawn(cfg: AccountConfig, db_path: PathBuf, sink: EventSink) -> std::io::Result<Self> {
        let account_id = cfg.id.clone();
        let backend = ImapBackend::new(cfg, db_path);
        Self::spawn_with_backend(account_id, backend, sink, WorkerOptions::default())
    }

    pub fn spawn_with_backend<B: WorkerBackend>(
        account_id: String,
        backend: B,
        sink: EventSink,
        opts: WorkerOptions,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let thread_account = account_id.clone();
        std::thread::Builder::new()
            .name(format!("imap-worker-{account_id}"))
            .spawn(move || run_worker(&thread_account, rx, backend, sink, opts))?;
        Ok(Self { account_id, tx })
    }

    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    /// Queues a command. Returns false if the worker thread has exited.
    pub fn submit(&self, cmd: ImapCommand) -> bool {
        self.tx.send(cmd).is_ok()
    }
}

/// Groups `(account_id, mailbox, uid)` references (as returned by the
/// storage helpers) into per-(account, mailbox) UID lists, in a stable order.
pub fn group_by_mailbox(
    refs: impl IntoIterator<Item = (String, String, u32)>,
) -> Vec<((String, String), Vec<u32>)> {
    let mut grouped: std::collections::BTreeMap<(String, String), Vec<u32>> =
        std::collections::BTreeMap::new();
    for (account_id, mailbox, uid) in refs {
        grouped.entry((account_id, mailbox)).or_default().push(uid);
    }
    grouped.into_iter().collect()
}

/// Merges runs of consecutive `SetFlags` commands. Flags are absolute, so
/// only the last state per (mailbox, UID) matters; UIDs ending in the same
/// state are then sent together. Other commands keep their position and
/// break runs (a flag change before a move still happens before it).
pub fn coalesce(cmds: Vec<ImapCommand>) -> Vec<ImapCommand> {
    #[derive(Default)]
    struct Run {
        mailbox_order: Vec<String>,
        // mailbox -> (uid -> (unread, flagged)), plus first-seen uid order.
        state: HashMap<String, (HashMap<u32, (bool, bool)>, Vec<u32>)>,
    }

    impl Run {
        fn add(&mut self, mailbox: String, uids: Vec<u32>, unread: bool, flagged: bool) {
            if !self.state.contains_key(&mailbox) {
                self.mailbox_order.push(mailbox.clone());
            }
            let (map, order) = self.state.entry(mailbox).or_default();
            for uid in uids {
                if map.insert(uid, (unread, flagged)).is_none() {
                    order.push(uid);
                }
            }
        }

        fn flush(&mut self, out: &mut Vec<ImapCommand>) {
            for mailbox in self.mailbox_order.drain(..) {
                let Some((map, order)) = self.state.remove(&mailbox) else {
                    continue;
                };
                let mut groups: Vec<((bool, bool), Vec<u32>)> = Vec::new();
                for uid in order {
                    let st = map[&uid];
                    match groups.iter_mut().find(|(k, _)| *k == st) {
                        Some((_, uids)) => uids.push(uid),
                        None => groups.push((st, vec![uid])),
                    }
                }
                for ((unread, flagged), mut uids) in groups {
                    uids.sort_unstable();
                    out.push(ImapCommand::SetFlags {
                        mailbox: mailbox.clone(),
                        uids,
                        unread,
                        flagged,
                    });
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut run = Run::default();
    for cmd in cmds {
        match cmd {
            ImapCommand::SetFlags {
                mailbox,
                uids,
                unread,
                flagged,
            } => run.add(mailbox, uids, unread, flagged),
            other => {
                run.flush(&mut out);
                out.push(other);
            }
        }
    }
    run.flush(&mut out);
    merge_draft_saves(out)
}

/// Uploads only the newest save of each draft: the worker reads the cached row when it
/// runs, so earlier queued saves of the same draft add nothing but the server copies
/// they would have replaced.
fn merge_draft_saves(cmds: Vec<ImapCommand>) -> Vec<ImapCommand> {
    let mut out: Vec<ImapCommand> = Vec::with_capacity(cmds.len());
    for cmd in cmds {
        if let ImapCommand::SaveDraft { message_id, replaces } = &cmd
            && let Some(at) = out.iter().position(|c| {
                matches!(c, ImapCommand::SaveDraft { message_id: m, .. } if m == message_id)
            })
        {
            let ImapCommand::SaveDraft { replaces: mut merged, .. } = out.remove(at) else {
                unreachable!()
            };
            for r in replaces {
                if !merged.contains(r) {
                    merged.push(r.clone());
                }
            }
            out.push(ImapCommand::SaveDraft { message_id: message_id.clone(), replaces: merged });
            continue;
        }
        out.push(cmd);
    }
    out
}

fn backoff_delay(opts: &WorkerOptions, consecutive_failures: u32) -> Duration {
    if consecutive_failures == 0 {
        return Duration::ZERO;
    }
    let factor = 1u32 << (consecutive_failures - 1).min(16);
    opts.backoff_base
        .checked_mul(factor)
        .unwrap_or(opts.backoff_max)
        .min(opts.backoff_max)
}

/// The worker loop. Runs until every sender is dropped and the queue is
/// empty.
pub fn run_worker<B: WorkerBackend>(
    account_id: &str,
    rx: mpsc::Receiver<ImapCommand>,
    mut backend: B,
    sink: EventSink,
    opts: WorkerOptions,
) {
    let mut queue: VecDeque<ImapCommand> = VecDeque::new();
    let mut failures = 0u32;
    let mut retry_not_before: Option<Instant> = None;
    let mut open = true;

    while open || !queue.is_empty() {
        if queue.is_empty() {
            let next = if backend.is_connected() {
                // Future IDLE support goes here: IDLE on the open
                // connection instead of sleeping, leaving it when a command
                // arrives or the idle period ends.
                match rx.recv_timeout(opts.idle_disconnect) {
                    Ok(cmd) => Some(cmd),
                    Err(RecvTimeoutError::Timeout) => {
                        backend.disconnect();
                        None
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        open = false;
                        None
                    }
                }
            } else {
                match rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => {
                        open = false;
                        None
                    }
                }
            };
            match next {
                Some(cmd) => queue.push_back(cmd),
                None => continue,
            }
        }
        while let Ok(cmd) = rx.try_recv() {
            queue.push_back(cmd);
        }

        let batch = coalesce(queue.drain(..).collect());
        let mut offline: Option<(String, Vec<String>)> = None;
        for cmd in batch {
            if let Some((_, skipped)) = &mut offline {
                // The server is unreachable right now; don't spend another
                // round of retries on every queued command.
                skipped.push(cmd.describe());
                continue;
            }
            let mut attempt = 0u32;
            loop {
                attempt += 1;
                if !backend.is_connected()
                    && let Some(t) = retry_not_before
                {
                    let now = Instant::now();
                    if t > now {
                        std::thread::sleep(t - now);
                    }
                }
                let connected = if backend.is_connected() {
                    Ok(())
                } else {
                    backend.connect()
                };
                let result = connected.and_then(|()| backend.execute(&cmd));
                match result {
                    Ok(outcome) => {
                        failures = 0;
                        retry_not_before = None;
                        if let Some(detail) = outcome.warning {
                            sink(WorkerEvent::Warning {
                                account_id: account_id.to_string(),
                                detail,
                            });
                        }
                        if outcome.cache_changed {
                            sink(WorkerEvent::CacheChanged {
                                account_id: account_id.to_string(),
                            });
                        }
                        break;
                    }
                    Err(err) => {
                        let transient = backend.is_transient(&err);
                        if transient {
                            backend.disconnect();
                            failures = failures.saturating_add(1);
                            retry_not_before =
                                Some(Instant::now() + backoff_delay(&opts, failures));
                        }
                        if transient && attempt < opts.max_attempts {
                            continue;
                        }
                        let detail = format!("{err:#}");
                        sink(WorkerEvent::Failed {
                            account_id: account_id.to_string(),
                            action: cmd.describe(),
                            detail: detail.clone(),
                        });
                        if transient {
                            offline = Some((detail, Vec::new()));
                        }
                        break;
                    }
                }
            }
        }
        if let Some((detail, skipped)) = offline
            && !skipped.is_empty()
        {
            sink(WorkerEvent::Failed {
                account_id: account_id.to_string(),
                action: format!("{} more queued change(s)", skipped.len()),
                detail,
            });
        }
    }
    backend.disconnect();
}

/// Production backend: one IMAP session plus a cache DB connection.
pub struct ImapBackend {
    cfg: AccountConfig,
    db_path: PathBuf,
    password: Box<dyn Fn(&AccountConfig) -> anyhow::Result<String> + Send>,
    session: Option<Session<Connection>>,
    caps: ServerCaps,
    db: Option<MailDb>,
    role_cache: HashMap<FolderRole, Option<String>>,
}

impl ImapBackend {
    pub fn new(cfg: AccountConfig, db_path: PathBuf) -> Self {
        Self::with_password_source(
            cfg,
            db_path,
            Box::new(|cfg: &AccountConfig| {
                crate::oauth::load_session_secret(cfg).map_err(|err| anyhow::anyhow!("{err}"))
            }),
        )
    }

    pub fn with_password_source(
        cfg: AccountConfig,
        db_path: PathBuf,
        password: Box<dyn Fn(&AccountConfig) -> anyhow::Result<String> + Send>,
    ) -> Self {
        Self {
            cfg,
            db_path,
            password,
            session: None,
            caps: ServerCaps::default(),
            db: None,
            role_cache: HashMap::new(),
        }
    }

    fn db(&mut self) -> anyhow::Result<&mut MailDb> {
        if self.db.is_none() {
            self.db = Some(MailDb::open(&self.db_path)?);
        }
        Ok(self.db.as_mut().expect("db opened above"))
    }

    fn resolve_role(&mut self, role: FolderRole) -> anyhow::Result<Option<String>> {
        if let Some(found) = self.role_cache.get(&role) {
            return Ok(found.clone());
        }
        let session = self.session.as_mut().expect("connected");
        let found = imap_smtp::resolve_imap_mailbox(session, role)?;
        self.role_cache.insert(role, found.clone());
        Ok(found)
    }

    /// Creates the Archive folder on a server that has none and records it,
    /// so the folder list shows it without waiting for the next sync.
    fn create_archive_folder(&mut self) -> anyhow::Result<String> {
        let account_id = self.cfg.id.clone();
        let session = self.session.as_mut().expect("connected");
        let created = imap_smtp::create_archive_mailbox(session, &account_id)?;
        self.db()?.add_mailbox(&created)?;
        self.role_cache
            .insert(FolderRole::Archive, Some(created.name.clone()));
        Ok(created.name)
    }

    /// Moves `uids` from `mailbox` to `dest` on the server, then points the cache at
    /// the copies (or drops the rows so the destination's sync refetches them).
    /// `new_role` is the role the moved rows take when it isn't the one they carry.
    fn move_uids(
        &mut self,
        mailbox: &str,
        uids: &[u32],
        dest: &str,
        new_role: Option<FolderRole>,
    ) -> anyhow::Result<CommandOutcome> {
        let account_id = self.cfg.id.clone();
        let caps = self.caps;
        if dest.eq_ignore_ascii_case(mailbox) {
            return Ok(CommandOutcome::default());
        }
        self.select(mailbox)?;
        let session = self.session.as_mut().expect("connected");
        let outcome = imap_smtp::move_selected_uids(session, caps, uids, dest)?;

        let db = self.db()?;
        let stored_dest_validity = db.mailbox_sync_state(&account_id, dest)?.uid_validity;
        let mapping = outcome
            .copyuid
            .filter(|c| stored_dest_validity.is_none_or(|v| v == c.dest_uid_validity));
        let mut unmapped: Vec<u32> = uids.to_vec();
        if let Some(copy) = &mapping {
            db.relocate_local_uids(&account_id, mailbox, dest, &copy.mapping)?;
            if let Some(role) = new_role {
                let moved: Vec<u32> = copy.mapping.iter().map(|&(_, new)| new).collect();
                db.set_folder_for_uids(&account_id, dest, &moved, role)?;
            }
            unmapped.retain(|u| !copy.mapping.iter().any(|(src, _)| src == u));
        }
        // Without COPYUID the cached rows would keep the old UID and
        // mailbox; drop them so the destination sync refetches them.
        db.delete_local_uids(&account_id, mailbox, &unmapped)?;

        Ok(CommandOutcome {
            warning: outcome.expunge_skipped_for_foreign.map(|n| {
                format!(
                    "Moved message(s) were copied to {dest} but the originals stay \
                     flagged \\Deleted in {mailbox}: {n} other message(s) there are \
                     marked deleted too and the server lacks UIDPLUS"
                )
            }),
            cache_changed: true,
        })
    }

    /// Selects `mailbox` after checking its UIDVALIDITY; returns its message count.
    fn select(&mut self, mailbox: &str) -> anyhow::Result<u32> {
        let account_id = self.cfg.id.clone();
        if self.db.is_none() {
            self.db = Some(MailDb::open(&self.db_path)?);
        }
        let (Some(session), Some(db)) = (self.session.as_mut(), self.db.as_ref()) else {
            anyhow::bail!("not connected");
        };
        Ok(imap_smtp::select_verified(session, db, &account_id, mailbox)?.exists)
    }
}

impl WorkerBackend for ImapBackend {
    fn is_connected(&self) -> bool {
        self.session.is_some()
    }

    fn connect(&mut self) -> anyhow::Result<()> {
        let password = (self.password)(&self.cfg)?;
        let mut session = imap_smtp::connect_imap(&self.cfg, &password)?;
        self.caps = ServerCaps::query(&mut session).unwrap_or_default();
        self.session = Some(session);
        Ok(())
    }

    fn disconnect(&mut self) {
        if let Some(mut session) = self.session.take() {
            let _ = session.logout();
        }
    }

    fn execute(&mut self, cmd: &ImapCommand) -> anyhow::Result<CommandOutcome> {
        let account_id = self.cfg.id.clone();
        let caps = self.caps;
        match cmd {
            ImapCommand::SetFlags {
                mailbox,
                uids,
                unread,
                flagged,
            } => {
                self.select(mailbox)?;
                let session = self.session.as_mut().expect("connected");
                imap_smtp::store_flags(session, uids, *unread, *flagged)?;
                Ok(CommandOutcome::default())
            }
            ImapCommand::MarkRead { mailbox, uids } => {
                self.select(mailbox)?;
                let session = self.session.as_mut().expect("connected");
                imap_smtp::add_seen(session, Some(uids))?;
                Ok(CommandOutcome::default())
            }
            ImapCommand::MarkAllRead { mailbox } => {
                if self.select(mailbox)? == 0 {
                    return Ok(CommandOutcome::default());
                }
                let session = self.session.as_mut().expect("connected");
                imap_smtp::add_seen(session, None)?;
                let changed = self.db()?.mark_mailbox_read(&account_id, mailbox)?;
                Ok(CommandOutcome {
                    warning: None,
                    cache_changed: changed > 0,
                })
            }
            ImapCommand::Delete { mailbox, uids } => {
                self.select(mailbox)?;
                let session = self.session.as_mut().expect("connected");
                let outcome = imap_smtp::delete_selected_uids(session, caps, uids)?;
                let removed = self.db()?.delete_local_uids(&account_id, mailbox, uids)?;
                Ok(CommandOutcome {
                    warning: outcome.expunge_skipped_for_foreign.map(|n| {
                        format!(
                            "Deleted message(s) were only flagged \\Deleted in {mailbox}: \
                             {n} other message(s) there are marked deleted too and the server \
                             lacks UIDPLUS, so nothing was expunged"
                        )
                    }),
                    cache_changed: removed > 0,
                })
            }
            ImapCommand::Move {
                mailbox,
                uids,
                target,
            } => {
                let dest = match self.resolve_role(*target)? {
                    Some(dest) => dest,
                    None if *target == FolderRole::Archive => self.create_archive_folder()?,
                    None => anyhow::bail!("no {} folder found on the server", target.display_name()),
                };
                self.move_uids(mailbox, uids, &dest, None)
            }
            ImapCommand::MoveToMailbox {
                mailbox,
                uids,
                dest,
            } => self.move_uids(mailbox, uids, dest, Some(FolderRole::Custom)),
            ImapCommand::AppendSent { raw, local_row_id } => {
                let Some(sent) = self.resolve_role(FolderRole::Sent)? else {
                    anyhow::bail!("no Sent folder found on the server");
                };
                let session = self.session.as_mut().expect("connected");
                let appended = imap_smtp::append_message(session, &sent, raw, true)?;
                let mut cache_changed = false;
                if let (Some((validity, uid)), Some(local_id)) = (appended, local_row_id) {
                    let db = self.db()?;
                    let stored = db.mailbox_sync_state(&account_id, &sent)?.uid_validity;
                    if stored.is_none_or(|v| v == validity) {
                        cache_changed =
                            db.bind_local_row_to_server(local_id, &account_id, &sent, uid)?;
                    }
                }
                Ok(CommandOutcome {
                    warning: None,
                    cache_changed,
                })
            }
            ImapCommand::SaveDraft { message_id, replaces } => {
                let drafts = self.resolve_role(FolderRole::Drafts)?;
                let cfg = self.cfg.clone();
                let pending = self.db()?.pending_draft_raw(&cfg, message_id)?;
                let mut cache_changed = false;
                let mut stale: Vec<(String, u32)> = replaces.clone();
                if let Some((row_id, raw)) = pending {
                    let Some(drafts) = drafts else {
                        anyhow::bail!("no Drafts folder found on the server");
                    };
                    let session = self.session.as_mut().expect("connected");
                    let appended = imap_smtp::append_message_flagged(
                        session,
                        &drafts,
                        &raw,
                        &[imap::types::Flag::Draft, imap::types::Flag::Seen],
                    )?;
                    if let Some((validity, uid)) = appended {
                        let db = self.db()?;
                        let stored = db.mailbox_sync_state(&account_id, &drafts)?.uid_validity;
                        let bound = stored.is_none_or(|v| v == validity)
                            && db.bind_local_row_to_server(&row_id, &account_id, &drafts, uid)?;
                        cache_changed = bound;
                        if !bound {
                            // The draft changed or went away while this uploaded.
                            stale.push((drafts.clone(), uid));
                        }
                    }
                }
                if !stale.is_empty() {
                    let mut by_mailbox: std::collections::BTreeMap<String, Vec<u32>> = Default::default();
                    for (mailbox, uid) in stale {
                        by_mailbox.entry(mailbox).or_default().push(uid);
                    }
                    for (mailbox, uids) in by_mailbox {
                        self.select(&mailbox)?;
                        let session = self.session.as_mut().expect("connected");
                        imap_smtp::delete_selected_uids(session, caps, &uids)?;
                        cache_changed |= self.db()?.delete_local_uids(&account_id, &mailbox, &uids)? > 0;
                    }
                }
                Ok(CommandOutcome { warning: None, cache_changed })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn flags(mailbox: &str, uids: &[u32], unread: bool, flagged: bool) -> ImapCommand {
        ImapCommand::SetFlags {
            mailbox: mailbox.to_string(),
            uids: uids.to_vec(),
            unread,
            flagged,
        }
    }

    fn mv(mailbox: &str, uids: &[u32]) -> ImapCommand {
        ImapCommand::Move {
            mailbox: mailbox.to_string(),
            uids: uids.to_vec(),
            target: FolderRole::Archive,
        }
    }

    #[test]
    fn coalesce_keeps_one_save_per_draft_and_every_copy_it_replaces() {
        let save = |m: &str, uid: u32| ImapCommand::SaveDraft {
            message_id: m.to_string(),
            replaces: if uid == 0 { Vec::new() } else { vec![("Drafts".to_string(), uid)] },
        };
        let out = coalesce(vec![save("a", 0), save("b", 4), save("a", 7), save("a", 8)]);
        assert_eq!(
            out,
            vec![
                save("b", 4),
                ImapCommand::SaveDraft {
                    message_id: "a".to_string(),
                    replaces: vec![("Drafts".to_string(), 7), ("Drafts".to_string(), 8)],
                },
            ]
        );
    }

    #[test]
    fn coalesce_same_uids_last_state_wins() {
        let out = coalesce(vec![
            flags("INBOX", &[1, 2], false, false),
            flags("INBOX", &[1, 2], true, false),
            flags("INBOX", &[2, 1], false, true),
        ]);
        assert_eq!(out, vec![flags("INBOX", &[1, 2], false, true)]);
    }

    #[test]
    fn coalesce_merges_uids_reaching_same_state() {
        // Holding `j` through unread mail: many "mark read" ops.
        let out = coalesce(vec![
            flags("INBOX", &[5], false, false),
            flags("INBOX", &[6], false, false),
            flags("INBOX", &[7], false, true),
            flags("INBOX", &[4], false, false),
        ]);
        assert_eq!(
            out,
            vec![
                flags("INBOX", &[4, 5, 6], false, false),
                flags("INBOX", &[7], false, true),
            ]
        );
    }

    #[test]
    fn coalesce_keeps_mailboxes_apart_and_respects_other_commands() {
        let out = coalesce(vec![
            flags("INBOX", &[1], false, false),
            flags("Archive", &[1], true, false),
            mv("INBOX", &[1]),
            flags("INBOX", &[1], true, false),
            flags("INBOX", &[1], false, false),
        ]);
        assert_eq!(
            out,
            vec![
                flags("INBOX", &[1], false, false),
                flags("Archive", &[1], true, false),
                mv("INBOX", &[1]),
                flags("INBOX", &[1], false, false),
            ]
        );
    }

    #[test]
    fn groups_refs_by_account_and_mailbox() {
        let grouped = group_by_mailbox(vec![
            ("b".to_string(), "INBOX".to_string(), 3),
            ("a".to_string(), "INBOX".to_string(), 2),
            ("a".to_string(), "INBOX".to_string(), 1),
            ("a".to_string(), "Sent".to_string(), 9),
        ]);
        assert_eq!(
            grouped,
            vec![
                (("a".to_string(), "INBOX".to_string()), vec![2, 1]),
                (("a".to_string(), "Sent".to_string()), vec![9]),
                (("b".to_string(), "INBOX".to_string()), vec![3]),
            ]
        );
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let opts = WorkerOptions {
            backoff_base: Duration::from_millis(100),
            backoff_max: Duration::from_millis(350),
            ..WorkerOptions::default()
        };
        assert_eq!(backoff_delay(&opts, 0), Duration::ZERO);
        assert_eq!(backoff_delay(&opts, 1), Duration::from_millis(100));
        assert_eq!(backoff_delay(&opts, 2), Duration::from_millis(200));
        assert_eq!(backoff_delay(&opts, 3), Duration::from_millis(350));
        assert_eq!(backoff_delay(&opts, 40), Duration::from_millis(350));
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Connect,
        Disconnect,
        Exec(ImapCommand),
    }

    /// Scripted backend: `fail_exec` errors pop per execute call
    /// (Some(true) = transient, Some(false) = permanent).
    struct FakeBackend {
        connected: bool,
        log: Arc<Mutex<Vec<Call>>>,
        exec_script: VecDeque<Option<bool>>,
        connect_fails: u32,
    }

    #[derive(Debug, thiserror::Error)]
    #[error("fake {0}")]
    struct FakeErr(&'static str);

    impl WorkerBackend for FakeBackend {
        fn is_connected(&self) -> bool {
            self.connected
        }
        fn connect(&mut self) -> anyhow::Result<()> {
            self.log.lock().unwrap().push(Call::Connect);
            if self.connect_fails > 0 {
                self.connect_fails -= 1;
                return Err(FakeErr("transient").into());
            }
            self.connected = true;
            Ok(())
        }
        fn disconnect(&mut self) {
            if self.connected {
                self.log.lock().unwrap().push(Call::Disconnect);
            }
            self.connected = false;
        }
        fn execute(&mut self, cmd: &ImapCommand) -> anyhow::Result<CommandOutcome> {
            self.log.lock().unwrap().push(Call::Exec(cmd.clone()));
            match self.exec_script.pop_front().flatten() {
                Some(true) => Err(FakeErr("transient").into()),
                Some(false) => Err(FakeErr("permanent").into()),
                None => Ok(CommandOutcome {
                    warning: None,
                    cache_changed: matches!(cmd, ImapCommand::Move { .. }),
                }),
            }
        }
        fn is_transient(&self, err: &anyhow::Error) -> bool {
            err.to_string().contains("transient")
        }
    }

    fn fast_opts() -> WorkerOptions {
        WorkerOptions {
            idle_disconnect: Duration::from_millis(60),
            max_attempts: 3,
            backoff_base: Duration::from_millis(1),
            backoff_max: Duration::from_millis(5),
        }
    }

    fn harness(
        exec_script: Vec<Option<bool>>,
        connect_fails: u32,
    ) -> (FakeBackend, Arc<Mutex<Vec<Call>>>, EventSink, Arc<Mutex<Vec<WorkerEvent>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        let sink: EventSink = Arc::new(move |e| ev.lock().unwrap().push(e));
        (
            FakeBackend {
                connected: false,
                log: log.clone(),
                exec_script: exec_script.into(),
                connect_fails,
            },
            log,
            sink,
            events,
        )
    }

    #[test]
    fn queued_commands_share_one_connection_and_are_coalesced() {
        let (backend, log, sink, events) = harness(vec![], 0);
        let (tx, rx) = mpsc::channel();
        for uid in 1..=5 {
            tx.send(flags("INBOX", &[uid], false, false)).unwrap();
        }
        tx.send(mv("INBOX", &[3])).unwrap();
        drop(tx);
        run_worker("acc", rx, backend, sink, fast_opts());

        assert_eq!(
            *log.lock().unwrap(),
            vec![
                Call::Connect,
                Call::Exec(flags("INBOX", &[1, 2, 3, 4, 5], false, false)),
                Call::Exec(mv("INBOX", &[3])),
                Call::Disconnect,
            ]
        );
        assert_eq!(
            *events.lock().unwrap(),
            vec![WorkerEvent::CacheChanged {
                account_id: "acc".into()
            }]
        );
    }

    #[test]
    fn transient_failure_reconnects_and_retries() {
        let (backend, log, sink, events) = harness(vec![Some(true)], 1);
        let (tx, rx) = mpsc::channel();
        tx.send(flags("INBOX", &[9], true, false)).unwrap();
        drop(tx);
        run_worker("acc", rx, backend, sink, fast_opts());
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                Call::Connect, // fails
                Call::Connect,
                Call::Exec(flags("INBOX", &[9], true, false)), // transient error
                Call::Disconnect,
                Call::Connect,
                Call::Exec(flags("INBOX", &[9], true, false)),
                Call::Disconnect,
            ]
        );
        assert!(events.lock().unwrap().is_empty());
    }

    #[test]
    fn permanent_failure_is_reported_without_retry_and_keeps_connection() {
        let (backend, log, sink, events) = harness(vec![Some(false)], 0);
        let (tx, rx) = mpsc::channel();
        tx.send(mv("INBOX", &[1])).unwrap();
        tx.send(flags("INBOX", &[2], false, true)).unwrap();
        drop(tx);
        run_worker("acc", rx, backend, sink, fast_opts());
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                Call::Connect,
                Call::Exec(mv("INBOX", &[1])),
                Call::Exec(flags("INBOX", &[2], false, true)),
                Call::Disconnect,
            ]
        );
        let events = events.lock().unwrap();
        assert!(matches!(
            &events[0],
            WorkerEvent::Failed { action, detail, .. }
                if action.contains("move 1") && detail.contains("permanent")
        ));
    }

    #[test]
    fn unreachable_server_fails_batch_once_not_per_command() {
        let (backend, log, sink, events) = harness(vec![], 100);
        let (tx, rx) = mpsc::channel();
        tx.send(mv("INBOX", &[1])).unwrap();
        tx.send(mv("INBOX", &[2])).unwrap();
        tx.send(mv("INBOX", &[3])).unwrap();
        drop(tx);
        run_worker("acc", rx, backend, sink, fast_opts());
        let connects = log
            .lock()
            .unwrap()
            .iter()
            .filter(|c| **c == Call::Connect)
            .count();
        assert_eq!(connects, 3, "only the first command spends retries");
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert!(matches!(&events[1], WorkerEvent::Failed { action, .. } if action.starts_with("2 more")));
    }

    #[test]
    fn disconnects_when_idle_and_reconnects_lazily() {
        let (backend, log, sink, _events) = harness(vec![], 0);
        let worker =
            ImapWorker::spawn_with_backend("acc".into(), backend, sink, fast_opts()).unwrap();
        assert!(worker.submit(flags("INBOX", &[1], false, false)));
        std::thread::sleep(Duration::from_millis(300));
        assert!(worker.submit(flags("INBOX", &[2], false, false)));
        std::thread::sleep(Duration::from_millis(30));
        drop(worker);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                Call::Connect,
                Call::Exec(flags("INBOX", &[1], false, false)),
                Call::Disconnect, // idle
                Call::Connect,
                Call::Exec(flags("INBOX", &[2], false, false)),
                Call::Disconnect, // handle dropped
            ]
        );
    }
}
