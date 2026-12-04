//! A long-lived, per-account IMAP worker.
//!
//! The app records each [`ImapCommand`] in the cache's queue of changes for the
//! server ([`MailDb::enqueue_op`]) and wakes the account's worker; one background
//! thread per account sends what is queued, in order, over a single reused
//! connection: it connects lazily, logs out after a period of inactivity, and
//! marks each op done once the server has it. Consecutive flag changes are
//! coalesced so e.g. holding `j` through unread mail costs one STORE per batch
//! instead of one login per message.
//!
//! When the server can't be reached (offline, signed out, a dropped connection)
//! the ops stay queued, and the worker tries again with exponential backoff, or
//! at once when told the network is back ([`ImapWorker::retry_now`]). An op the
//! server refuses (NO/BAD, a message that is gone) is dropped on its own and
//! reported. Ops left over when the app closes are sent by the next worker.
//! Failures, caveats and the state of the queue come back as [`WorkerEvent`]s.
//!
//! IDLE is not implemented here (see [`crate::InboxWatcher`]), but the shape
//! allows it: the wait for the next signal in `run_worker` (`recv_timeout` while
//! connected) is where a future version would IDLE on the open connection.

use crate::append_retry::{self, AppendTries, SentCopy};
use crate::config::AccountConfig;
use crate::imap_smtp::{self, ServerCaps};
use crate::model::FolderRole;
use crate::pending_ops::PendingOp;
use crate::storage::MailDb;
use anyhow::Context;
use imap::{Connection, Session};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Work for the IMAP worker. UIDs refer to `mailbox` as cached locally.
///
/// Queued ops are stored as this enum's JSON, so renaming a variant or field
/// strands the ops older builds left waiting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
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
    /// Permanently delete every message in the mailbox (Empty Trash, Empty Junk),
    /// cached or not: flag them all `\Deleted` and EXPUNGE, then drop the cached rows.
    EmptyMailbox { mailbox: String },
    /// APPEND a sent message to the Sent mailbox with `\Seen`. When the
    /// server reports APPENDUID, the local Sent row `local_row_id` is tied to
    /// the server copy so the next sync does not duplicate it.
    AppendSent {
        /// Queued beside the op's JSON as a blob, not in it.
        #[serde(skip)]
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
            Self::EmptyMailbox { mailbox } => format!("empty {mailbox}"),
            Self::AppendSent { .. } => "save a copy to Sent".to_string(),
            Self::SaveDraft { .. } => "save a draft to the Drafts folder".to_string(),
        }
    }

    /// Whether the op names messages by UID but names none (so it does nothing).
    fn has_no_messages(&self) -> bool {
        match self {
            Self::SetFlags { uids, .. }
            | Self::Move { uids, .. }
            | Self::MoveToMailbox { uids, .. }
            | Self::Delete { uids, .. }
            | Self::MarkRead { uids, .. } => uids.is_empty(),
            Self::MarkAllRead { .. }
            | Self::EmptyMailbox { .. }
            | Self::AppendSent { .. }
            | Self::SaveDraft { .. } => false,
        }
    }
}

/// Reports from a worker to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    /// The server refused a change for good; it was dropped from the queue.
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
    /// The account's queue of changes for the server: how many are waiting, and,
    /// once the server has been out of reach for a few tries, why (they are kept
    /// and sent when it can be reached). Sent when either changes.
    Queue {
        account_id: String,
        waiting: usize,
        stalled: Option<String>,
    },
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
    /// Drops a connection that is likely dead (it just failed, or the network
    /// changed under it) without waiting on it.
    fn reset(&mut self) {
        self.disconnect();
    }
    fn execute(&mut self, cmd: &ImapCommand) -> anyhow::Result<CommandOutcome>;
    /// Whether `err` from [`Self::execute`] means the connection is broken and a
    /// reconnect may help. Such ops stay queued; any other error drops the op.
    fn is_transient(&self, err: &anyhow::Error) -> bool {
        imap_smtp::is_connection_error(err)
    }
    /// Whether `err` from [`Self::connect`] means the server refused the
    /// sign-in. Trying again won't help, so the queue waits for
    /// [`ImapWorker::retry_now`] (the app sends it once a sync gets through).
    fn is_sign_in_refused(&self, err: &anyhow::Error) -> bool {
        let _ = err;
        false
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WorkerOptions {
    /// Log out after this long without commands.
    pub idle_disconnect: Duration,
    /// Failed tries in a row (the server out of reach) before the queue is
    /// reported as stalled.
    pub max_attempts: u32,
    /// Wait after the first failed try; doubles per failure in a row.
    pub backoff_base: Duration,
    pub backoff_max: Duration,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            idle_disconnect: Duration::from_secs(60),
            max_attempts: 3,
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(5 * 60),
        }
    }
}

/// What wakes a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    /// Ops were queued.
    Wake,
    /// Try now on a fresh connection, whatever the backoff says.
    Retry,
}

/// Handle to a running worker. Dropping it stops the worker after the op it is
/// sending; what is still queued waits in the cache for the next worker.
pub struct ImapWorker {
    account_id: String,
    tx: mpsc::Sender<Signal>,
    stop: Arc<AtomicBool>,
}

impl Drop for ImapWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl ImapWorker {
    /// Starts the production worker for `cfg`, reading the keyring
    /// credential (password, or an OAuth2 access token) on each (re)connect
    /// and sending the ops queued in the cache at `db_path`. It starts with
    /// whatever is already queued.
    pub fn spawn(cfg: AccountConfig, db_path: PathBuf, sink: EventSink) -> std::io::Result<Self> {
        let account_id = cfg.id.clone();
        let backend = ImapBackend::new(cfg, db_path.clone());
        Self::spawn_with_backend(account_id, db_path, backend, sink, WorkerOptions::default())
    }

    pub fn spawn_with_backend<B: WorkerBackend>(
        account_id: String,
        db_path: PathBuf,
        backend: B,
        sink: EventSink,
        opts: WorkerOptions,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread_account = account_id.clone();
        std::thread::Builder::new()
            .name(format!("imap-worker-{account_id}"))
            .spawn(move || {
                run_worker(
                    &thread_account,
                    &db_path,
                    rx,
                    &thread_stop,
                    backend,
                    sink,
                    opts,
                )
            })?;
        Ok(Self {
            account_id,
            tx,
            stop,
        })
    }

    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    /// Tells the worker that ops were queued. A worker waiting out a backoff
    /// sends them when it ends. Returns false if the worker thread has exited.
    pub fn wake(&self) -> bool {
        self.tx.send(Signal::Wake).is_ok()
    }

    /// Sends what is queued now, on a fresh connection, without waiting out a
    /// backoff: the network came back, the computer woke up, or the app came to
    /// the front. Returns false if the worker thread has exited.
    pub fn retry_now(&self) -> bool {
        self.tx.send(Signal::Retry).is_ok()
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

/// Queued ops merged for sending: `cmd`, and the `seq`s of the ops that sending
/// it settles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub seqs: Vec<i64>,
    pub cmd: ImapCommand,
}

/// [`coalesce_ops`] for bare commands.
pub fn coalesce(cmds: Vec<ImapCommand>) -> Vec<ImapCommand> {
    let ops = cmds
        .into_iter()
        .enumerate()
        .map(|(seq, cmd)| PendingOp {
            seq: seq as i64,
            cmd,
        })
        .collect();
    coalesce_ops(ops).into_iter().map(|b| b.cmd).collect()
}

/// Merges runs of consecutive `SetFlags` ops. Flags are absolute, so only
/// the last state per (mailbox, UID) matters; UIDs ending in the same state
/// are then sent together. Other ops keep their position and break runs (a
/// flag change before a move still happens before it). The last command a
/// run turns into settles all of the run's ops. Ops naming no UIDs must be
/// left out first: they turn into no command.
pub fn coalesce_ops(ops: Vec<PendingOp>) -> Vec<Batch> {
    #[derive(Default)]
    struct Run {
        mailbox_order: Vec<String>,
        // mailbox -> (uid -> (unread, flagged)), plus first-seen uid order.
        state: HashMap<String, (HashMap<u32, (bool, bool)>, Vec<u32>)>,
        seqs: Vec<i64>,
    }

    impl Run {
        fn add(&mut self, seq: i64, mailbox: String, uids: Vec<u32>, unread: bool, flagged: bool) {
            self.seqs.push(seq);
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

        fn flush(&mut self, out: &mut Vec<Batch>) {
            let start = out.len();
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
                    out.push(Batch {
                        seqs: Vec::new(),
                        cmd: ImapCommand::SetFlags {
                            mailbox: mailbox.clone(),
                            uids,
                            unread,
                            flagged,
                        },
                    });
                }
            }
            let seqs = std::mem::take(&mut self.seqs);
            if out.len() > start
                && let Some(last) = out.last_mut()
            {
                last.seqs = seqs;
            }
        }
    }

    let mut out = Vec::new();
    let mut run = Run::default();
    for op in ops {
        match op.cmd {
            ImapCommand::SetFlags {
                mailbox,
                uids,
                unread,
                flagged,
            } => run.add(op.seq, mailbox, uids, unread, flagged),
            other => {
                run.flush(&mut out);
                out.push(Batch {
                    seqs: vec![op.seq],
                    cmd: other,
                });
            }
        }
    }
    run.flush(&mut out);
    merge_draft_saves(out)
}

/// Uploads only the newest save of each draft: the worker reads the cached row when it
/// runs, so earlier queued saves of the same draft add nothing but the server copies
/// they would have replaced.
fn merge_draft_saves(batches: Vec<Batch>) -> Vec<Batch> {
    let mut out: Vec<Batch> = Vec::with_capacity(batches.len());
    for batch in batches {
        if let ImapCommand::SaveDraft { message_id, replaces } = &batch.cmd
            && let Some(at) = out.iter().position(|b| {
                matches!(&b.cmd, ImapCommand::SaveDraft { message_id: m, .. } if m == message_id)
            })
        {
            let Batch {
                seqs: mut merged_seqs,
                cmd: ImapCommand::SaveDraft { replaces: mut merged, .. },
            } = out.remove(at)
            else {
                unreachable!()
            };
            for r in replaces {
                if !merged.contains(r) {
                    merged.push(r.clone());
                }
            }
            merged_seqs.extend(&batch.seqs);
            out.push(Batch {
                seqs: merged_seqs,
                cmd: ImapCommand::SaveDraft { message_id: message_id.clone(), replaces: merged },
            });
            continue;
        }
        out.push(batch);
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

/// One sender per account at a time. A worker replaced while it sends (the
/// account's settings changed) finishes its op before the new one reads the
/// queue, so no op goes out twice.
fn account_lane(account_id: &str) -> Arc<Mutex<()>> {
    static LANES: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    LANES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(account_id.to_string())
        .or_default()
        .clone()
}

/// Local storage trouble (the cache busy or unwritable) is worth retrying, not a
/// reason to drop the user's change.
fn is_storage_error(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.downcast_ref::<rusqlite::Error>().is_some())
}

/// Where a worker stands with its queue between sends.
#[derive(Default)]
struct Progress {
    /// Failed tries in a row, the server out of reach.
    failures: u32,
    /// Nothing is sent before this (a backoff).
    retry_at: Option<Instant>,
    /// Failed often enough to tell the user; cleared when an op gets through.
    stalled: bool,
    /// The server refused the sign-in: nothing is sent until a retry.
    signed_out: bool,
    last_error: Option<String>,
    /// The last [`WorkerEvent::Queue`] sent.
    reported: Option<(usize, Option<String>)>,
}

impl Progress {
    fn failed(&mut self, opts: &WorkerOptions, detail: String) {
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(Instant::now() + backoff_delay(opts, self.failures));
        self.stalled |= self.failures >= opts.max_attempts;
        self.last_error = Some(detail);
    }

    fn sign_in_refused(&mut self, detail: String) {
        self.signed_out = true;
        self.retry_at = None;
        self.stalled = true;
        self.last_error = Some(detail);
    }

    fn got_through(&mut self) {
        self.failures = 0;
        self.retry_at = None;
        self.stalled = false;
        self.last_error = None;
    }
}

/// The worker loop: sends what is queued, then waits for a signal, the end of
/// a backoff, or the idle timeout. Runs until the handle is dropped.
fn run_worker<B: WorkerBackend>(
    account_id: &str,
    db_path: &Path,
    rx: mpsc::Receiver<Signal>,
    stop: &AtomicBool,
    mut backend: B,
    sink: EventSink,
    opts: WorkerOptions,
) {
    let mut db: Option<MailDb> = None;
    let mut progress = Progress::default();
    while !stop.load(Ordering::Acquire) {
        if !progress.signed_out && progress.retry_at.is_none_or(|t| Instant::now() >= t) {
            progress.retry_at = None;
            if db.is_none() {
                match MailDb::open(db_path) {
                    Ok(opened) => db = Some(opened),
                    Err(err) => progress.failed(&opts, format!("{err:#}")),
                }
            }
            if let Some(db) = &db {
                send_queued(
                    account_id,
                    db,
                    &mut backend,
                    &sink,
                    &opts,
                    &mut progress,
                    stop,
                );
            }
        }
        if let Some(db) = &db {
            report_queue(account_id, db, &sink, &mut progress);
        }

        let wait = match progress.retry_at {
            Some(t) => Some(t.saturating_duration_since(Instant::now())),
            None if backend.is_connected() => Some(opts.idle_disconnect),
            None => None,
        };
        let signal = match wait {
            Some(wait) => rx.recv_timeout(wait),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match signal {
            Ok(first) => {
                let mut retry = first == Signal::Retry;
                while let Ok(next) = rx.try_recv() {
                    retry |= next == Signal::Retry;
                }
                if retry {
                    // The connection likely died with the network or in sleep.
                    backend.reset();
                    progress.failures = 0;
                    progress.retry_at = None;
                    progress.signed_out = false;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if progress.retry_at.is_none() {
                    backend.disconnect();
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    backend.disconnect();
}

/// Sends the account's queued ops in order until they are all done or the
/// server can't be reached (then the rest stay queued for the next try).
fn send_queued<B: WorkerBackend>(
    account_id: &str,
    db: &MailDb,
    backend: &mut B,
    sink: &EventSink,
    opts: &WorkerOptions,
    progress: &mut Progress,
    stop: &AtomicBool,
) {
    let lane = account_lane(account_id);
    let _turn = lane.lock().unwrap_or_else(PoisonError::into_inner);
    let ops = match db.pending_ops(account_id) {
        Ok(ops) => ops,
        Err(err) => {
            progress.failed(opts, format!("{err:#}"));
            return;
        }
    };
    let (empty, ops): (Vec<PendingOp>, Vec<PendingOp>) =
        ops.into_iter().partition(|op| op.cmd.has_no_messages());
    if !empty.is_empty() {
        let _ = db.finish_ops(&empty.iter().map(|op| op.seq).collect::<Vec<_>>());
    }
    for batch in coalesce_ops(ops) {
        if stop.load(Ordering::Acquire) {
            return;
        }
        if !backend.is_connected()
            && let Err(err) = backend.connect()
        {
            // Not reaching the server keeps every op for later; a refused
            // sign-in keeps them until the account is signed in to again.
            backend.reset();
            if backend.is_sign_in_refused(&err) {
                progress.sign_in_refused(format!("{err:#}"));
            } else {
                progress.failed(opts, format!("{err:#}"));
            }
            return;
        }
        let result = backend.execute(&batch.cmd).map_err(|err| {
            let transient = backend.is_transient(&err) || is_storage_error(&err);
            (err, transient)
        });
        match result {
            Ok(outcome) => {
                progress.got_through();
                // Should this fail, the op runs again later; all of them can.
                let _ = db.finish_ops(&batch.seqs);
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
            }
            Err((err, true)) => {
                backend.reset();
                progress.failed(opts, format!("{err:#}"));
                return;
            }
            Err((err, false)) => {
                let _ = db.finish_ops(&batch.seqs);
                sink(WorkerEvent::Failed {
                    account_id: account_id.to_string(),
                    action: batch.cmd.describe(),
                    detail: format!("{err:#}"),
                });
            }
        }
    }
}

/// Sends a [`WorkerEvent::Queue`] when the count or the stall changed.
fn report_queue(account_id: &str, db: &MailDb, sink: &EventSink, progress: &mut Progress) {
    let Ok(waiting) = db.pending_op_count(account_id) else {
        return;
    };
    if waiting == 0 {
        progress.stalled = false;
    }
    let stalled = progress
        .stalled
        .then(|| progress.last_error.clone().unwrap_or_default());
    let now = (waiting, stalled);
    if progress.reported.as_ref() != Some(&now) {
        sink(WorkerEvent::Queue {
            account_id: account_id.to_string(),
            waiting: now.0,
            stalled: now.1.clone(),
        });
        progress.reported = Some(now);
    }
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
    /// The messages this worker has tried to APPEND, to spot a retry.
    append_tries: AppendTries,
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
            append_tries: AppendTries::default(),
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

    fn reset(&mut self) {
        // LOGOUT on a dead socket would wait out the read timeout.
        self.session = None;
    }

    fn is_sign_in_refused(&self, err: &anyhow::Error) -> bool {
        crate::account_problem::classify(err, self.cfg.provider.oauth_only()).needs_sign_in()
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
            ImapCommand::EmptyMailbox { mailbox } => {
                // Whatever got queued, only the account's Trash or Junk is emptied.
                anyhow::ensure!(
                    self.db()?.mailbox_is_emptiable(&account_id, mailbox)?,
                    "{mailbox} is not this account's Trash or Junk folder; not emptying it"
                );
                let exists = self.select(mailbox)?;
                if exists > 0 {
                    let session = self.session.as_mut().expect("connected");
                    imap_smtp::empty_selected_mailbox(session)?;
                }
                let db = self.db()?;
                let cached = db.local_uids(&account_id, mailbox)?;
                let removed = db.delete_local_uids(&account_id, mailbox, &cached)?;
                Ok(CommandOutcome {
                    warning: None,
                    cache_changed: removed > 0,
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
                // An APPEND whose reply was lost may have been stored: before a
                // retry, look for the message rather than filing it twice.
                let message_id = imap_smtp::raw_message_id(raw);
                let retry = message_id
                    .as_deref()
                    .is_some_and(|id| self.append_tries.note(&format!("sent:{id}")));
                let session = self.session.as_mut().expect("connected");
                let mut validity = None;
                let action = append_retry::sent_copy_action(retry, || {
                    let id = message_id.as_deref().context("no Message-ID to look for")?;
                    let (found_validity, uids) =
                        imap_smtp::uids_with_message_id(session, &sent, id)?;
                    validity = found_validity;
                    Ok(uids)
                });
                let appended = match action {
                    SentCopy::Append => imap_smtp::append_message(session, &sent, raw, true)?,
                    SentCopy::AlreadyThere(uid) => validity.map(|validity| (validity, uid)),
                };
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
                if let (Some((row_id, _)), Some(drafts)) = (&pending, &drafts) {
                    // A retried upload may have left a copy the cache doesn't
                    // know about: delete it, then upload the draft afresh.
                    if self.append_tries.note(&format!("draft:{message_id}:{row_id}")) {
                        let cached = self.db()?.local_uids(&account_id, drafts)?;
                        let replaced: Vec<u32> = replaces
                            .iter()
                            .filter(|(m, _)| m == drafts)
                            .map(|(_, uid)| *uid)
                            .collect();
                        let session = self.session.as_mut().expect("connected");
                        let strays = append_retry::draft_strays(true, &replaced, &cached, || {
                            imap_smtp::uids_with_message_id(session, drafts, message_id)
                                .map(|(_, uids)| uids)
                        });
                        stale.extend(strays.into_iter().map(|uid| (drafts.clone(), uid)));
                    }
                }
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
    use crate::sync_state::tests::{TempDb, temp_db};
    use std::collections::VecDeque;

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

    #[test]
    fn coalesced_ops_settle_every_seq_once() {
        let op = |seq: i64, cmd: ImapCommand| PendingOp { seq, cmd };
        let save = |m: &str| ImapCommand::SaveDraft {
            message_id: m.to_string(),
            replaces: Vec::new(),
        };
        let batches = coalesce_ops(vec![
            op(1, flags("INBOX", &[1], false, false)),
            op(2, flags("Archive", &[1], true, false)),
            op(3, flags("INBOX", &[2], true, false)),
            op(4, mv("INBOX", &[1])),
            op(5, save("d")),
            op(6, flags("INBOX", &[3], false, false)),
            op(7, save("d")),
        ]);
        let seqs: Vec<Vec<i64>> = batches.iter().map(|b| b.seqs.clone()).collect();
        assert_eq!(
            seqs,
            vec![vec![], vec![], vec![1, 2, 3], vec![4], vec![6], vec![5, 7]],
            "a run's last command settles the run; merged draft saves settle both"
        );
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Connect,
        Disconnect,
        Exec(ImapCommand),
    }

    /// Scripted backend. Each execute pops `script` (Some(true) = transient
    /// error, Some(false) = permanent, None or empty = success); connecting
    /// fails while `offline` is set.
    struct FakeBackend {
        connected: bool,
        log: Arc<Mutex<Vec<Call>>>,
        script: Arc<Mutex<VecDeque<Option<bool>>>>,
        offline: Arc<AtomicBool>,
        refused: Arc<AtomicBool>,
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
            if self.offline.load(Ordering::SeqCst) {
                return Err(FakeErr("network unreachable").into());
            }
            if self.refused.load(Ordering::SeqCst) {
                return Err(FakeErr("login refused").into());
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
            match self.script.lock().unwrap().pop_front().flatten() {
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
        fn is_sign_in_refused(&self, err: &anyhow::Error) -> bool {
            err.to_string().contains("refused")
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

    /// A worker for `account` on a temp cache, with its backend's controls.
    struct Harness {
        tmp: TempDb,
        account: String,
        log: Arc<Mutex<Vec<Call>>>,
        events: Arc<Mutex<Vec<WorkerEvent>>>,
        script: Arc<Mutex<VecDeque<Option<bool>>>>,
        offline: Arc<AtomicBool>,
        refused: Arc<AtomicBool>,
    }

    impl Harness {
        fn new(account: &str) -> Self {
            Self {
                tmp: temp_db(),
                account: account.to_string(),
                log: Arc::default(),
                events: Arc::default(),
                script: Arc::default(),
                offline: Arc::default(),
                refused: Arc::default(),
            }
        }

        fn queue(&self, cmd: ImapCommand) {
            self.tmp.db.enqueue_op(&self.account, &cmd).unwrap();
        }

        fn spawn(&self, opts: WorkerOptions) -> ImapWorker {
            let backend = FakeBackend {
                connected: false,
                log: self.log.clone(),
                script: self.script.clone(),
                offline: self.offline.clone(),
                refused: self.refused.clone(),
            };
            let events = self.events.clone();
            let sink: EventSink = Arc::new(move |e| events.lock().unwrap().push(e));
            ImapWorker::spawn_with_backend(
                self.account.clone(),
                self.tmp.dir.join("mail.db"),
                backend,
                sink,
                opts,
            )
            .unwrap()
        }

        fn waiting(&self) -> usize {
            self.tmp.db.pending_op_count(&self.account).unwrap()
        }

        fn execs(&self) -> Vec<ImapCommand> {
            self.log
                .lock()
                .unwrap()
                .iter()
                .filter_map(|c| match c {
                    Call::Exec(cmd) => Some(cmd.clone()),
                    _ => None,
                })
                .collect()
        }

        fn last_queue_event(&self) -> Option<(usize, Option<String>)> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|e| match e {
                    WorkerEvent::Queue {
                        waiting, stalled, ..
                    } => Some((*waiting, stalled.clone())),
                    _ => None,
                })
        }

        fn failures(&self) -> Vec<WorkerEvent> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| matches!(e, WorkerEvent::Failed { .. }))
                .cloned()
                .collect()
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn queued_ops_share_one_connection_and_are_coalesced() {
        let h = Harness::new("w-coalesce");
        for uid in 1..=5 {
            h.queue(flags("INBOX", &[uid], false, false));
        }
        h.queue(mv("INBOX", &[3]));
        let worker = h.spawn(fast_opts());
        wait_until("the queue is sent", || h.waiting() == 0);
        drop(worker);
        wait_until("the worker logs out", || {
            h.log.lock().unwrap().last() == Some(&Call::Disconnect)
        });
        assert_eq!(
            *h.log.lock().unwrap(),
            vec![
                Call::Connect,
                Call::Exec(flags("INBOX", &[1, 2, 3, 4, 5], false, false)),
                Call::Exec(mv("INBOX", &[3])),
                Call::Disconnect,
            ]
        );
        assert!(h.failures().is_empty());
        assert!(
            h.events
                .lock()
                .unwrap()
                .contains(&WorkerEvent::CacheChanged {
                    account_id: h.account.clone()
                })
        );
    }

    #[test]
    fn emptying_a_mailbox_survives_being_offline_and_runs_in_order() {
        let h = Harness::new("w-empty");
        h.offline.store(true, Ordering::SeqCst);
        let empty = ImapCommand::EmptyMailbox {
            mailbox: "Trash".into(),
        };
        h.queue(flags("INBOX", &[2], false, true));
        h.queue(empty.clone());
        let worker = h.spawn(fast_opts());
        wait_until("the worker reports the stall", || {
            h.last_queue_event().is_some_and(|(_, stalled)| stalled.is_some())
        });
        assert_eq!(h.waiting(), 2);
        h.offline.store(false, Ordering::SeqCst);
        assert!(worker.retry_now());
        wait_until("the queue is sent", || h.waiting() == 0);
        assert_eq!(h.execs(), vec![flags("INBOX", &[2], false, true), empty]);
        assert!(h.failures().is_empty());
    }

    #[test]
    fn describes_emptying_a_mailbox() {
        let cmd = ImapCommand::EmptyMailbox {
            mailbox: "Trash".into(),
        };
        assert_eq!(cmd.describe(), "empty Trash");
        assert!(!cmd.has_no_messages());
    }

    #[test]
    fn offline_changes_stay_queued_in_order_until_the_server_is_back() {
        let h = Harness::new("w-offline");
        h.offline.store(true, Ordering::SeqCst);
        h.queue(mv("INBOX", &[1]));
        h.queue(flags("INBOX", &[2], false, true));
        let worker = h.spawn(fast_opts());
        wait_until("the queue is reported stalled", || {
            matches!(h.last_queue_event(), Some((2, Some(_))))
        });
        assert!(h.execs().is_empty());
        assert!(
            h.failures().is_empty(),
            "nothing is dropped or reported as failed"
        );

        // A change made while offline joins the queue behind the others.
        h.queue(mv("INBOX", &[3]));
        assert!(worker.wake());
        wait_until("the new change is counted", || {
            matches!(h.last_queue_event(), Some((3, Some(_))))
        });

        h.offline.store(false, Ordering::SeqCst);
        assert!(worker.retry_now());
        wait_until("the queue is sent", || h.waiting() == 0);
        assert_eq!(
            h.execs(),
            vec![
                mv("INBOX", &[1]),
                flags("INBOX", &[2], false, true),
                mv("INBOX", &[3])
            ]
        );
        wait_until("the queue is reported empty", || {
            h.last_queue_event() == Some((0, None))
        });
    }

    #[test]
    fn a_connection_error_keeps_the_op_and_its_successors() {
        let h = Harness::new("w-transient");
        *h.script.lock().unwrap() = VecDeque::from([None, Some(true)]);
        h.queue(mv("INBOX", &[1]));
        h.queue(mv("INBOX", &[2]));
        h.queue(mv("INBOX", &[3]));
        let _worker = h.spawn(fast_opts());
        wait_until("the queue is sent", || h.waiting() == 0);
        assert_eq!(
            h.execs(),
            vec![
                mv("INBOX", &[1]),
                mv("INBOX", &[2]),
                mv("INBOX", &[2]),
                mv("INBOX", &[3])
            ],
            "the first is not sent again; the second is retried before the third"
        );
        assert!(h.failures().is_empty());
    }

    #[test]
    fn a_refused_op_is_dropped_alone_and_reported() {
        let h = Harness::new("w-permanent");
        *h.script.lock().unwrap() = VecDeque::from([Some(false)]);
        h.queue(mv("INBOX", &[1]));
        h.queue(flags("INBOX", &[2], false, true));
        let _worker = h.spawn(fast_opts());
        wait_until("the queue is settled", || h.waiting() == 0);
        assert_eq!(
            h.execs(),
            vec![mv("INBOX", &[1]), flags("INBOX", &[2], false, true)]
        );
        let failures = h.failures();
        assert_eq!(failures.len(), 1);
        assert!(matches!(
            &failures[0],
            WorkerEvent::Failed { action, detail, .. }
                if action.contains("move 1") && detail.contains("permanent")
        ));
    }

    #[test]
    fn retry_now_skips_the_backoff() {
        let h = Harness::new("w-retry");
        h.offline.store(true, Ordering::SeqCst);
        h.queue(mv("INBOX", &[1]));
        let opts = WorkerOptions {
            max_attempts: 1,
            backoff_base: Duration::from_secs(3600),
            backoff_max: Duration::from_secs(3600),
            ..fast_opts()
        };
        let worker = h.spawn(opts);
        wait_until("the queue is reported stalled", || {
            matches!(h.last_queue_event(), Some((1, Some(_))))
        });
        h.offline.store(false, Ordering::SeqCst);
        // Waking for a new op leaves the backoff alone ...
        h.queue(mv("INBOX", &[2]));
        assert!(worker.wake());
        wait_until("the new op is counted", || {
            matches!(h.last_queue_event(), Some((2, Some(_))))
        });
        assert!(h.execs().is_empty());
        // ... retrying ends it.
        assert!(worker.retry_now());
        wait_until("the queue is sent", || h.waiting() == 0);
        assert_eq!(h.execs(), vec![mv("INBOX", &[1]), mv("INBOX", &[2])]);
    }

    #[test]
    fn a_refused_sign_in_holds_the_queue_until_a_retry() {
        let h = Harness::new("w-signin");
        h.refused.store(true, Ordering::SeqCst);
        h.queue(mv("INBOX", &[1]));
        let worker = h.spawn(fast_opts());
        // Reported at once, with the server's reason ...
        wait_until(
            "the queue is reported stalled",
            || matches!(h.last_queue_event(), Some((1, Some(why))) if why.contains("refused")),
        );
        // ... and the password isn't tried again, not even for a new op.
        h.refused.store(false, Ordering::SeqCst);
        h.queue(mv("INBOX", &[2]));
        assert!(worker.wake());
        wait_until("the new op is counted", || {
            matches!(h.last_queue_event(), Some((2, Some(_))))
        });
        let connects = |h: &Harness| {
            let log = h.log.lock().unwrap();
            log.iter().filter(|c| matches!(c, Call::Connect)).count()
        };
        assert_eq!(connects(&h), 1);
        assert!(h.execs().is_empty());
        // Signed in again (a sync got through): the queue goes out.
        assert!(worker.retry_now());
        wait_until("the queue is sent", || h.waiting() == 0);
        assert_eq!(h.execs(), vec![mv("INBOX", &[1]), mv("INBOX", &[2])]);
        assert!(h.failures().is_empty());
        wait_until("the queue is reported empty", || {
            h.last_queue_event() == Some((0, None))
        });
    }

    #[test]
    fn a_new_worker_sends_what_an_earlier_one_left() {
        let h = Harness::new("w-replay");
        h.offline.store(true, Ordering::SeqCst);
        h.queue(mv("INBOX", &[1]));
        let first = h.spawn(fast_opts());
        wait_until("the queue is reported stalled", || {
            matches!(h.last_queue_event(), Some((1, Some(_))))
        });
        drop(first);
        h.queue(flags("INBOX", &[4], true, false));
        h.offline.store(false, Ordering::SeqCst);
        // As after a restart: the next worker starts with the queue.
        let _second = h.spawn(fast_opts());
        wait_until("the queue is sent", || h.waiting() == 0);
        assert_eq!(
            h.execs(),
            vec![mv("INBOX", &[1]), flags("INBOX", &[4], true, false)]
        );
    }

    #[test]
    fn disconnects_when_idle_and_reconnects_lazily() {
        let h = Harness::new("w-idle");
        let worker = h.spawn(fast_opts());
        h.queue(flags("INBOX", &[1], false, false));
        assert!(worker.wake());
        wait_until("the idle logout", || h.log.lock().unwrap().len() == 3);
        h.queue(flags("INBOX", &[2], false, false));
        assert!(worker.wake());
        wait_until("the second op is sent", || h.waiting() == 0);
        drop(worker);
        wait_until("the worker logs out", || h.log.lock().unwrap().len() == 6);
        assert_eq!(
            *h.log.lock().unwrap(),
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
