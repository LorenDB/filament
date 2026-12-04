//! The Outbox (`mail_core::outbox`): mail that waits for the network, for its
//! account, or for the time it was scheduled for.
//!
//! Send keeps its undo window; when the window passes the message is built in full
//! and stored in the cache's `outbox` table, and from there it is sent. An
//! unreachable server is retried with backoff and at once when the network comes
//! back; a refused sign-in or an untrusted certificate holds the account's mail
//! until a sync gets through again; a server's permanent refusal leaves it failed,
//! with the reason, for the person to send again, edit or delete. Each try marks
//! the row `sending` first, so a try the app's closing cut short is found on the
//! next start, and is only sent again once the Sent folder shows it did not go
//! out: the cached Sent folder, or for Gmail and Outlook (which file every message
//! sent through them) the server's. Elsewhere nothing can tell, so the person
//! decides.
//!
//! The sample inbox has an Outbox in memory, sends nothing, and "sends" after a
//! moment.

use super::later::now_epoch;
use super::*;
use mail_core::later::LaterChoice;
use mail_core::outbox::{
    self, INTERRUPTED_TEXT, Interrupted, NewOutboxMessage, OutboxDraft, OutboxEntry, OutboxState,
    SendFailure,
};

/// How long the sample inbox takes to "send".
const DEMO_SEND_DELAY: Duration = Duration::from_millis(1200);

#[derive(Default)]
pub(super) struct Outbox {
    /// The Outbox as last read (no message bytes).
    pub(super) entries: Vec<OutboxEntry>,
    /// Rows being sent right now.
    in_flight: HashSet<i64>,
    /// Interrupted sends whose Sent folder is being searched.
    checking: HashSet<i64>,
    /// The sample inbox's Outbox and snoozes, in memory.
    pub(super) demo_db: Option<MailDb>,
    /// When the next send from the composer goes (Send later); taken by it.
    pub(super) schedule: Option<i64>,
    /// "Delete this message?" is open for this row.
    pub(super) confirm_delete: Option<i64>,
}

/// What the composer kind is called in a stored Outbox row.
fn kind_name(kind: ComposeKind) -> &'static str {
    match kind {
        ComposeKind::New => "new",
        ComposeKind::Reply => "reply",
        ComposeKind::ReplyAll => "reply_all",
        ComposeKind::Forward => "forward",
        ComposeKind::Draft => "draft",
    }
}

fn kind_from_name(name: &str) -> ComposeKind {
    match name {
        "reply" => ComposeKind::Reply,
        "reply_all" => ComposeKind::ReplyAll,
        "forward" => ComposeKind::Forward,
        "draft" => ComposeKind::Draft,
        _ => ComposeKind::New,
    }
}

fn paths(list: &[String]) -> Vec<PathBuf> {
    list.iter().map(PathBuf::from).collect()
}

/// What to keep with an outgoing message so Edit can bring it back to the
/// composer, and its Sent copy can be recorded once it goes.
fn keep_for_outbox(draft: &SendDraft, origin: &SendOrigin) -> OutboxDraft {
    let attachments = |list: &[PathBuf]| -> Vec<String> {
        list.iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    };
    match origin {
        SendOrigin::Compose(snap) => OutboxDraft {
            from: snap.from.clone(),
            to: snap.to.clone(),
            cc: snap.cc.clone(),
            bcc: snap.bcc.clone(),
            show_cc: snap.show_cc,
            show_bcc: snap.show_bcc,
            subject: draft.subject.clone(),
            body: snap.body.clone(),
            rich_html: snap.rich_html,
            in_reply_to: snap.in_reply_to.clone(),
            references: snap.references.clone(),
            attachments: attachments(&snap.attachments),
            kind: kind_name(snap.kind).to_string(),
            reply_thread: None,
            thread_key: None,
            reply_text: None,
        },
        SendOrigin::QuickReply {
            thread_id,
            thread_key,
            body,
            attachments: files,
            ..
        } => OutboxDraft {
            from: draft
                .identity
                .as_ref()
                .map(|i| i.email.clone())
                .unwrap_or_default(),
            to: draft.to.join(", "),
            cc: draft.cc.join(", "),
            bcc: draft.bcc.join(", "),
            show_cc: !draft.cc.is_empty(),
            show_bcc: !draft.bcc.is_empty(),
            subject: draft.subject.clone(),
            body: draft.body_text.clone(),
            rich_html: draft.body_html.is_some(),
            in_reply_to: draft.in_reply_to.clone(),
            references: draft.references.clone(),
            attachments: attachments(files),
            kind: kind_name(ComposeKind::Reply).to_string(),
            reply_thread: Some(thread_id.clone()),
            thread_key: thread_key.clone(),
            reply_text: Some(body.clone()),
        },
    }
}

/// The composer as it was, for Edit.
fn snapshot_of(entry: &OutboxEntry) -> ComposeSnapshot {
    let d = &entry.draft;
    ComposeSnapshot {
        account_id: entry.account_id.clone(),
        to: d.to.clone(),
        cc: d.cc.clone(),
        bcc: d.bcc.clone(),
        show_cc: d.show_cc,
        show_bcc: d.show_bcc,
        subject: if d.subject == "(no subject)" {
            String::new()
        } else {
            d.subject.clone()
        },
        body: d.body.clone(),
        rich_html: d.rich_html,
        attachments: paths(&d.attachments),
        in_reply_to: d.in_reply_to.clone(),
        references: d.references.clone(),
        draft: None,
        kind: kind_from_name(&d.kind),
        reply_thread: None,
        reply_suffix: None,
        reply_opened_rich: false,
        from: d.from.clone(),
    }
}

/// Where the message was written, for recording its Sent copy.
fn origin_of(entry: &OutboxEntry) -> SendOrigin {
    let d = &entry.draft;
    match (&d.reply_thread, &d.reply_text) {
        (Some(thread_id), Some(text)) => SendOrigin::QuickReply {
            thread_id: thread_id.clone(),
            thread_key: d.thread_key.clone(),
            body: text.clone(),
            attachments: paths(&d.attachments),
            full: None,
        },
        _ => SendOrigin::Compose(snapshot_of(entry)),
    }
}

/// The message as `finish_send` records it in Sent.
fn send_draft_of(entry: &OutboxEntry, cfg: &AccountConfig) -> SendDraft {
    let d = &entry.draft;
    let split = mail_core::drafts::split_recipients;
    SendDraft {
        account_id: entry.account_id.clone(),
        to: split(&d.to),
        cc: split(&d.cc),
        bcc: split(&d.bcc),
        subject: d.subject.clone(),
        body_text: d.body.clone(),
        body_html: None,
        attachments: paths(&d.attachments),
        in_reply_to: d.in_reply_to.clone(),
        references: d.references.clone(),
        identity: cfg.alias_identity(&d.from),
        calendar: None,
    }
}

/// An SMTP error as the server gave it, without lettre's preamble.
fn clean_error(text: &str) -> &str {
    let text = text
        .trim()
        .trim_start_matches("sending message over SMTP:")
        .trim();
    text.split_once("error (")
        .and_then(|(_, rest)| rest.split_once("): "))
        .map_or(text, |(_, rest)| rest)
        .trim()
}

/// [`clean_error`], cut to fit one line of the status bar.
fn short_error(text: &str) -> String {
    let text = clean_error(text);
    const MAX: usize = 64;
    if text.chars().count() > MAX {
        let cut: String = text.chars().take(MAX).collect();
        format!("{}…", cut.trim_end())
    } else {
        text.to_string()
    }
}

/// How a row's state reads, and how loudly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Quiet,
    Busy,
    Warn,
    Danger,
}

impl MailApp {
    /// The cache Outbox rows and snoozes live in: the sample inbox's own, in
    /// memory, so it never writes to a real one.
    pub(super) fn local_db(&self) -> Option<&MailDb> {
        if self.demo_mode {
            self.outbox.demo_db.as_ref()
        } else {
            self.db.as_ref()
        }
    }

    fn reload_outbox(&mut self) {
        self.outbox.entries = self
            .local_db()
            .and_then(|db| db.outbox_entries().ok())
            .unwrap_or_default();
    }

    /// The rows of the Outbox in the open account (all of them, unified).
    fn outbox_rows(&self) -> Vec<&OutboxEntry> {
        let scoped = self.active_account.as_deref();
        self.outbox
            .entries
            .iter()
            .filter(|e| scoped.is_none_or(|a| a == e.account_id))
            .collect()
    }

    pub(super) fn outbox_count(&self) -> usize {
        self.outbox_rows().len()
    }

    /// The soonest a waiting message is due. Offline, nothing is: reconnecting
    /// sends what waits.
    pub(super) fn outbox_next_due(&self) -> Option<i64> {
        if !self.demo_mode && self.connectivity.network_down() {
            return None;
        }
        self.outbox
            .entries
            .iter()
            .filter(|e| !self.outbox.in_flight.contains(&e.id))
            .filter(|e| !(self.demo_mode && e.failure.is_some()))
            .filter_map(OutboxEntry::due_at)
            .min()
    }

    /// The count beside a folder in the rail and the drawer: unread
    /// conversations, and for the Outbox and Snoozed everything waiting there.
    pub(super) fn rail_count(&self, role: FolderRole) -> usize {
        match role {
            FolderRole::Outbox if self.outbox_count() > 0 => self.outbox_count(),
            FolderRole::Snoozed => {
                let scoped = self.active_account.as_deref();
                self.store
                    .threads
                    .iter()
                    .filter(|t| {
                        scoped.is_none_or(|a| a == t.account_id)
                            && self.store.shows_in(t, FolderRole::Snoozed)
                    })
                    .count()
            }
            _ => self
                .store
                .unread_count(self.active_account.as_deref(), role),
        }
    }

    /// Whether the rail lists `role` because of something only this computer
    /// keeps: mail in the Outbox, or snoozed conversations.
    pub(super) fn local_role_has_items(&self, role: FolderRole) -> bool {
        let scoped = self.active_account.as_deref();
        match role {
            FolderRole::Outbox => self.outbox_count() > 0,
            FolderRole::Snoozed => self.store.threads.iter().any(|t| {
                scoped.is_none_or(|a| a == t.account_id)
                    && self.store.shows_in(t, FolderRole::Snoozed)
            }),
            _ => false,
        }
    }

    /// Opens the Outbox and the snoozes at startup: interrupted sends are
    /// looked into, due mail goes, and the timer starts.
    pub(super) fn start_outbox_and_snoozes(&mut self, cx: &mut Context<Self>) {
        if self.demo_mode {
            self.outbox.demo_db = MailDb::open_in_memory().ok();
            self.seed_demo_outbox();
            self.seed_demo_snooze();
        }
        self.review_snoozes(cx);
        self.reload_outbox();
        self.recover_interrupted_sends(cx);
        let overdue = self
            .outbox
            .entries
            .iter()
            .filter(|e| e.send_at.is_some() && e.is_due(now_epoch()))
            .count();
        if overdue > 0 {
            self.set_status(match overdue {
                1 => "Sending a message scheduled while Filament Mail was closed".to_string(),
                n => format!("Sending {n} messages scheduled while Filament Mail was closed"),
            });
        }
        self.outbox_tick(cx);
        self.start_later_ticker(cx);
    }

    // ---- putting mail in -------------------------------------------------------------

    /// Send with a time: the composer's message goes to the Outbox for `at`.
    pub(super) fn send_compose_later(&mut self, at: i64, cx: &mut Context<Self>) {
        self.outbox.schedule = Some(at);
        self.send_compose(cx);
        // A send stopped by a field to fix keeps no time for the next Send (the
        // send check carries it, see `SendCheck`).
        self.outbox.schedule = None;
    }

    /// Builds the message off the UI thread (it reads the attached files) and
    /// stores it in the Outbox, due at `send_at` or at once. `sends_in_flight`
    /// counts it until it is stored, so quitting waits for that and no longer.
    pub(super) fn put_in_outbox(
        &mut self,
        cfg: AccountConfig,
        draft: SendDraft,
        origin: SendOrigin,
        send_at: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let keep = keep_for_outbox(&draft, &origin);
        let build_cfg = cfg.clone();
        let build_draft = draft.clone();
        let job = run_blocking("outbox-build", move || {
            outbox::build_message(&build_cfg, &build_draft, keep, send_at)
                .map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let built = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.stored_in_outbox(cfg, draft, origin, built, cx)
            });
        })
        .detach();
    }

    fn stored_in_outbox(
        &mut self,
        cfg: AccountConfig,
        draft: SendDraft,
        origin: SendOrigin,
        built: Result<NewOutboxMessage, String>,
        cx: &mut Context<Self>,
    ) {
        let stored = built.and_then(|msg| {
            let db = self
                .local_db()
                .ok_or_else(|| "the mail cache is not available".to_string())?;
            db.outbox_add(&msg, now_epoch())
                .map(|_| msg.send_at)
                .map_err(|e| format!("{e:#}"))
        });
        let send_at = match stored {
            Ok(send_at) => send_at,
            // Nothing was stored: the message goes back to where it was written,
            // with the reason.
            Err(err) => return self.finish_send(cfg, draft, origin, Err(err), cx),
        };
        self.sends_in_flight = self.sends_in_flight.saturating_sub(1);
        // The draft it was written as is done with: the Outbox has it now.
        if let SendOrigin::Compose(snap) = &origin
            && let Some((account, row)) = &snap.draft
        {
            self.remove_draft(account, row, None);
        }
        if let Some(at) = send_at {
            let when = self.time_ctx().later_phrase(at);
            self.set_status(format!(
                "Scheduled for {when} · Filament Mail sends it at that time if it's running; \
                 otherwise as soon as it next starts"
            ));
        } else if self.connectivity.network_down() {
            self.set_status(
                "Offline · the message waits in the Outbox and goes when you're back online",
            );
        }
        self.reload_outbox();
        if self.quit_when_idle {
            // Quitting: a try the exit would cut short is left for the next start,
            // which then needn't ask whether it went.
            self.quit_if_idle(cx);
            return;
        }
        self.outbox_tick(cx);
        cx.notify();
    }

    // ---- sending -------------------------------------------------------------------

    /// Sends what is due. Runs on the timer, after a change, and on reconnecting.
    pub(super) fn outbox_tick(&mut self, cx: &mut Context<Self>) {
        self.reload_outbox();
        if self.outbox.entries.is_empty() {
            return;
        }
        if !self.demo_mode && self.connectivity.network_down() {
            return;
        }
        let due = due_rows(
            &self.outbox.entries,
            &self.outbox.in_flight,
            now_epoch(),
            self.demo_mode,
        );
        for entry in due {
            self.outbox_send(entry, cx);
        }
    }

    pub(super) fn outbox_account(&self, account_id: &str) -> Option<AccountConfig> {
        if self.demo_mode {
            let acc = self.store.account_by_id(account_id)?;
            let mut cfg = AccountConfig::imap_preset(acc.id.clone(), acc.email.clone());
            cfg.label = acc.label.clone();
            return Some(cfg);
        }
        self.config
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
    }

    fn outbox_send(&mut self, entry: OutboxEntry, cx: &mut Context<Self>) {
        let id = entry.id;
        let now = now_epoch();
        let Some(cfg) = self.outbox_account(&entry.account_id) else {
            if let Some(db) = self.local_db() {
                let _ = db.outbox_claim(id);
                let _ = db.outbox_record_failure(
                    id,
                    SendFailure::Rejected,
                    "The account it was written from is no longer set up",
                    now,
                );
            }
            self.reload_outbox();
            return;
        };
        if !self.demo_mode && self.account_needs_sign_in(&cfg.id) {
            // It would only be refused again; it waits for the sign-in.
            if let Some(db) = self.local_db() {
                let _ = db.outbox_claim(id);
                let _ = db.outbox_record_failure(
                    id,
                    SendFailure::Account,
                    &format!("{} needs you to sign in again", cfg.label),
                    now,
                );
            }
            self.reload_outbox();
            return;
        }
        let Some(db) = self.local_db() else { return };
        if !db.outbox_claim(id).unwrap_or(false) {
            return;
        }
        let Ok(Some(payload)) = db.outbox_payload(id) else {
            return;
        };
        self.outbox.in_flight.insert(id);
        self.reload_outbox();
        cx.notify();
        // Dated when it leaves, not when it was written.
        let raw = outbox::restamp_date(&payload.raw, now);
        let sent_copy = outbox::restamp_date(&payload.sent_copy, now);
        if self.demo_mode {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DEMO_SEND_DELAY).await;
                let _ = this.update(cx, |app, cx| {
                    app.outbox_sent(id, cfg, Ok(()), sent_copy, cx)
                });
            })
            .detach();
            return;
        }
        let send_cfg = cfg.clone();
        let recipients = entry.recipients.clone();
        let job = run_blocking("outbox-send", move || -> Result<(), String> {
            let secret = oauth::load_session_secret(&send_cfg).map_err(|e| e.to_string())?;
            imap_smtp::send_raw_smtp(&send_cfg, &secret, &recipients, &raw)
                .map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.outbox_sent(id, cfg, result, sent_copy, cx)
            });
        })
        .detach();
    }

    /// A try finished: on success the Sent copy is recorded and the row goes;
    /// on failure the row waits, holds, or fails, as the error says.
    fn outbox_sent(
        &mut self,
        id: i64,
        cfg: AccountConfig,
        result: Result<(), String>,
        sent_copy: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        self.outbox.in_flight.remove(&id);
        let Some(entry) = self
            .local_db()
            .and_then(|db| db.outbox_entry(id).ok().flatten())
        else {
            return;
        };
        let subject = entry.draft.subject.clone();
        match result {
            Ok(()) => {
                if let Some(db) = self.local_db() {
                    let _ = db.outbox_mark_sent(id);
                }
                self.file_sent_copy(&entry, &cfg, sent_copy, cx);
            }
            Err(err) => {
                let failure = outbox::classify_send_error(&err, cfg.provider.oauth_only());
                if failure == SendFailure::Account {
                    // The banner says what the account needs, as for a sync.
                    self.note_account_error(&cfg.id, &err);
                }
                let state = self
                    .local_db()
                    .and_then(|db| {
                        db.outbox_record_failure(id, failure, &err, now_epoch())
                            .ok()
                    })
                    .flatten();
                let label = &cfg.label;
                match state {
                    Some(OutboxState::Waiting) if failure == SendFailure::Unreachable => {
                        self.set_status(format!(
                            "Couldn't reach {label} · \u{201c}{subject}\u{201d} waits in the Outbox"
                        ));
                    }
                    Some(OutboxState::Waiting) => self.set_status(format!(
                        "{label} didn't take \u{201c}{subject}\u{201d} yet · trying again soon"
                    )),
                    Some(OutboxState::Held) => self.set_error(format!(
                        "\u{201c}{subject}\u{201d} waits in the Outbox until {label} can sign in"
                    )),
                    _ => self.set_error(format!(
                        "Couldn't send \u{201c}{subject}\u{201d}: {} · it's in the Outbox",
                        short_error(&err)
                    )),
                }
            }
        }
        self.reload_outbox();
        cx.notify();
    }

    /// SMTP took the message: files its Sent copy as a send from the composer
    /// would, then takes it out of the Outbox.
    fn file_sent_copy(
        &mut self,
        entry: &OutboxEntry,
        cfg: &AccountConfig,
        sent_copy: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        if self.demo_mode {
            let d = &entry.draft;
            if let Some(thread_id) = self.store.create_sent_thread_with_attachments(
                &entry.account_id,
                &d.to,
                &d.subject,
                &d.body,
                Vec::new(),
            ) {
                self.stamp_sent_from(&thread_id, &entry.account_id, &d.from);
            }
            self.set_status(format!("Sent via {} (demo)", cfg.label));
        } else {
            let draft = send_draft_of(entry, cfg);
            let origin = origin_of(entry);
            // `finish_send` counts this send as one it was waiting for.
            self.sends_in_flight += 1;
            self.finish_send(
                cfg.clone(),
                draft,
                origin,
                Ok(SentMessage {
                    message_id: entry.message_id.clone(),
                    raw: sent_copy,
                }),
                cx,
            );
        }
        if let Some(db) = self.local_db() {
            let _ = db.outbox_remove(entry.id);
        }
        if !self.demo_mode {
            self.reload_store_from_db(cx);
        }
    }

    // ---- getting through again -------------------------------------------------------

    /// The network came back or the computer woke: what waits out a backoff is
    /// due now, and interrupted sends are looked into again.
    pub(super) fn outbox_reconnected(&mut self, cx: &mut Context<Self>) {
        if let Some(db) = self.local_db() {
            let _ = db.outbox_retry_now();
        }
        self.recover_interrupted_sends(cx);
        self.outbox_tick(cx);
    }

    /// A sync got through to `accounts`: mail held for them is due again.
    pub(super) fn outbox_accounts_reached(&mut self, accounts: &[String], cx: &mut Context<Self>) {
        let mut released = 0;
        if let Some(db) = self.local_db() {
            for account in accounts {
                released += db.outbox_release_held(account).unwrap_or(0);
            }
        }
        if released > 0 {
            self.outbox_tick(cx);
        }
    }

    /// Rows left `sending` (the app stopped mid-try) or `sent` (it stopped before
    /// filing the Sent copy). See the module documentation.
    fn recover_interrupted_sends(&mut self, cx: &mut Context<Self>) {
        let stuck: Vec<OutboxEntry> = self
            .outbox
            .entries
            .iter()
            .filter(|e| matches!(e.state, OutboxState::Sending | OutboxState::Sent))
            .filter(|e| {
                !self.outbox.in_flight.contains(&e.id) && !self.outbox.checking.contains(&e.id)
            })
            .cloned()
            .collect();
        for entry in stuck {
            let Some(cfg) = self.outbox_account(&entry.account_id) else {
                continue;
            };
            let in_cache = !self.demo_mode
                && self
                    .local_db()
                    .and_then(|db| db.has_sent_copy(&entry.account_id, &entry.message_id).ok())
                    .unwrap_or(false);
            if entry.state == OutboxState::Sent {
                if in_cache {
                    if let Some(db) = self.local_db() {
                        let _ = db.outbox_remove(entry.id);
                    }
                } else {
                    let copy = self
                        .local_db()
                        .and_then(|db| db.outbox_payload(entry.id).ok().flatten())
                        .map(|p| p.sent_copy)
                        .unwrap_or_default();
                    self.file_sent_copy(&entry, &cfg, copy, cx);
                }
                continue;
            }
            let server_files = !self.demo_mode && cfg.server_saves_sent_copy();
            match outbox::interrupted_verdict(in_cache, server_files, None) {
                Interrupted::AlreadySent => {
                    if let Some(db) = self.local_db() {
                        let _ = db.outbox_remove(entry.id);
                    }
                }
                Interrupted::AskUser => {
                    if let Some(db) = self.local_db() {
                        let _ = db.outbox_record_failure(
                            entry.id,
                            SendFailure::Interrupted,
                            INTERRUPTED_TEXT,
                            now_epoch(),
                        );
                    }
                }
                Interrupted::SendAgain => {}
                Interrupted::CheckLater => self.check_sent_folder(entry, cfg, cx),
            }
        }
        self.reload_outbox();
    }

    /// Searches the server's Sent folder for an interrupted send's Message-ID.
    fn check_sent_folder(
        &mut self,
        entry: OutboxEntry,
        cfg: AccountConfig,
        cx: &mut Context<Self>,
    ) {
        if self.connectivity.network_down() {
            return;
        }
        let id = entry.id;
        self.outbox.checking.insert(id);
        let message_id = entry.message_id.clone();
        let check_cfg = cfg.clone();
        let job = run_blocking("outbox-check-sent", move || -> Result<bool, String> {
            let secret = oauth::load_session_secret(&check_cfg).map_err(|e| e.to_string())?;
            imap_smtp::sent_folder_has_message_id(&check_cfg, &secret, &message_id)
                .map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let found = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.outbox.checking.remove(&id);
                let verdict = outbox::interrupted_verdict(false, true, Some(found.map_err(|_| ())));
                let Some(db) = app.local_db() else { return };
                match verdict {
                    Interrupted::AlreadySent => {
                        let _ = db.outbox_remove(id);
                        app.set_status(format!(
                            "\u{201c}{}\u{201d} had gone out before Filament Mail closed",
                            entry.draft.subject
                        ));
                        app.request_sync(SyncScope::All, false, cx);
                    }
                    Interrupted::SendAgain => {
                        let _ = db.outbox_requeue(id);
                    }
                    // Asked again on the next reconnect.
                    Interrupted::CheckLater | Interrupted::AskUser => {}
                }
                app.outbox_tick(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ---- what the person does with a row ---------------------------------------------

    fn outbox_send_now(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(db) = self.local_db() {
            let _ = db.outbox_send_now(id);
        }
        self.outbox_tick(cx);
        if self.connectivity.network_down() && !self.demo_mode {
            self.set_status("Offline · it goes as soon as you're back online");
        }
        cx.notify();
    }

    /// Back to the composer, out of the Outbox until it is sent again.
    fn outbox_edit(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(entry) = self.outbox.entries.iter().find(|e| e.id == id).cloned() else {
            return;
        };
        if matches!(entry.state, OutboxState::Sending | OutboxState::Sent) {
            self.set_status("It's being sent right now");
            cx.notify();
            return;
        }
        let removed = self
            .local_db()
            .and_then(|db| db.outbox_remove(id).ok())
            .unwrap_or(false);
        if !removed {
            return;
        }
        self.park_open_compose(cx);
        self.restore_compose(snapshot_of(&entry));
        self.ensure_spell_checker(cx);
        self.reload_outbox();
        self.set_status("Back in the composer · it's out of the Outbox until you send it");
        cx.notify();
    }

    fn outbox_delete(&mut self, id: i64, cx: &mut Context<Self>) {
        self.outbox.confirm_delete = None;
        let gone = self
            .local_db()
            .and_then(|db| db.outbox_remove(id).ok())
            .unwrap_or(false);
        if gone {
            self.set_status("Deleted from the Outbox · it won't be sent");
        }
        self.reload_outbox();
        cx.notify();
    }

    /// Keys while "Delete this message?" is open: it takes all of them.
    pub(super) fn outbox_delete_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.outbox.confirm_delete else {
            return false;
        };
        match key {
            "enter" => self.outbox_delete(id, cx),
            "escape" => {
                self.outbox.confirm_delete = None;
                cx.notify();
            }
            _ => {}
        }
        true
    }

    // ---- the sample inbox ------------------------------------------------------------

    /// Send later in the sample inbox: the message waits in its Outbox, in memory.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn schedule_demo_compose(
        &mut self,
        snapshot: ComposeSnapshot,
        to: &str,
        cc: &str,
        bcc: &str,
        subject: &str,
        body: &str,
        at: i64,
        cx: &mut Context<Self>,
    ) {
        let Some(cfg) = self.outbox_account(&snapshot.account_id) else {
            return;
        };
        let split = mail_core::drafts::split_recipients;
        let draft = SendDraft {
            account_id: cfg.id.clone(),
            to: split(to),
            cc: split(cc),
            bcc: split(bcc),
            subject: subject.to_string(),
            body_text: body.to_string(),
            body_html: None,
            attachments: Vec::new(),
            in_reply_to: snapshot.in_reply_to.clone(),
            references: snapshot.references.clone(),
            identity: None,
            calendar: None,
        };
        let origin = SendOrigin::Compose(snapshot);
        let keep = keep_for_outbox(&draft, &origin);
        let stored = outbox::build_message(&cfg, &draft, keep, Some(at))
            .map_err(|e| format!("{e:#}"))
            .and_then(|msg| {
                let db = self.local_db().ok_or("no Outbox")?;
                db.outbox_add(&msg, now_epoch())
                    .map_err(|e| format!("{e:#}"))
            });
        match stored {
            Ok(_) => {
                if let SendOrigin::Compose(snap) = &origin
                    && let Some(thread) = snap.reply_thread.clone()
                {
                    self.clear_quick_reply_thread(&thread);
                }
                self.clear_compose();
                let when = self.time_ctx().later_phrase(at);
                self.set_status(format!(
                    "Scheduled for {when} · Filament Mail sends it at that time if it's running; \
                     otherwise as soon as it next starts"
                ));
                self.reload_outbox();
            }
            Err(err) => {
                self.compose_error = Some(ComposeError {
                    field: None,
                    message: format!("Couldn't schedule it: {err}"),
                });
            }
        }
        cx.notify();
    }

    fn seed_demo_outbox(&mut self) {
        let Some(acc) = self.store.accounts.first() else {
            return;
        };
        let Some(db) = self.outbox.demo_db.as_ref() else {
            return;
        };
        let tomorrow = LaterChoice::TomorrowMorning
            .at(&jiff::Zoned::now())
            .map(|z| z.timestamp().as_second());
        seed_demo_outbox(db, acc, now_epoch(), tomorrow);
    }

    // ---- views ---------------------------------------------------------------------

    /// Whether the list shows the Outbox: it is open, and has mail or no server
    /// Outbox conversations to show instead.
    pub(super) fn outbox_view_active(&self, no_threads: bool) -> bool {
        self.folder_selection == FolderSelection::Role(FolderRole::Outbox)
            && (self.outbox_count() > 0 || no_threads)
    }

    fn outbox_state_text(
        &self,
        e: &OutboxEntry,
        times: &times::TimeCtx,
    ) -> (String, Option<String>, Tone) {
        let now = times.now().timestamp().as_second();
        let label = self
            .store
            .account_by_id(&e.account_id)
            .map_or_else(|| e.account_id.clone(), |a| a.label.clone());
        let error = e
            .last_error
            .as_deref()
            .map(|text| clean_error(text).to_string());
        match e.state {
            OutboxState::Sending => ("Sending\u{2026}".to_string(), None, Tone::Busy),
            OutboxState::Sent => (
                "Sent · filing it in Sent\u{2026}".to_string(),
                None,
                Tone::Busy,
            ),
            OutboxState::Held => (format!("Waiting for {label} to sign in"), error, Tone::Warn),
            OutboxState::Failed if e.failure == Some(SendFailure::Interrupted) => (
                "Couldn't tell whether it was sent".to_string(),
                Some(INTERRUPTED_TEXT.to_string()),
                Tone::Danger,
            ),
            // The server's reason goes underneath, where it has room to wrap.
            OutboxState::Failed => ("Couldn't send".to_string(), error, Tone::Danger),
            OutboxState::Waiting if e.is_scheduled(now) => (
                format!("Scheduled for {}", times.later(e.send_at.unwrap_or(now))),
                None,
                Tone::Quiet,
            ),
            OutboxState::Waiting
                if e.failure == Some(SendFailure::Unreachable)
                    || (!self.demo_mode && self.connectivity.network_down()) =>
            {
                let next = e
                    .next_try
                    .filter(|&t| t > now)
                    .map(|t| format!("Trying again at {}", times.later(t)));
                ("Waiting for connection".to_string(), next, Tone::Warn)
            }
            OutboxState::Waiting if e.failure == Some(SendFailure::Temporary) => (
                format!(
                    "Trying again {}",
                    e.next_try
                        .map_or_else(|| "soon".to_string(), |t| times.later_phrase(t))
                ),
                error,
                Tone::Warn,
            ),
            OutboxState::Waiting => ("Waiting to send".to_string(), None, Tone::Quiet),
        }
    }

    /// The Outbox in the list's place, or `None` when it is not open.
    pub(super) fn render_outbox_list(
        &self,
        theme: &FilamentTheme,
        mobile: bool,
        no_threads: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.outbox_view_active(no_threads) {
            return None;
        }
        let rows = self.outbox_rows();
        let times = self.time_ctx();
        let pad = if mobile { 16.0 } else { 14.0 };
        let mut list = div()
            .id("outbox-list")
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(pad))
                    .pt(px(6.0))
                    .pb(px(10.0))
                    .border_b_1()
                    .border_color(theme.line.opacity(0.45))
                    .text_color(theme.mute)
                    .text_size(theme.text(filament_ui::TextStep::Ui))
                    .line_height(theme.text_leading(filament_ui::TextStep::Ui))
                    .child(if rows.is_empty() {
                        "The Outbox is empty. Mail waits here while it can't go out yet, \
                         and mail you schedule waits for its time."
                    } else {
                        "Mail waits here until it can go out. Scheduled mail goes at its \
                         time if Filament Mail is running; otherwise as soon as it next starts."
                    }),
            );
        let many_accounts = self.active_account.is_none() && self.store.accounts.len() > 1;
        for entry in rows {
            let id = entry.id;
            let (state, detail, tone) = self.outbox_state_text(entry, &times);
            let tone_color = match tone {
                Tone::Quiet => theme.mute,
                Tone::Busy => theme.ink,
                Tone::Warn => theme.warn,
                Tone::Danger => theme.danger,
            };
            let busy = matches!(entry.state, OutboxState::Sending | OutboxState::Sent);
            let recipients = {
                let d = &entry.draft;
                let all: Vec<&str> = [d.to.as_str(), d.cc.as_str(), d.bcc.as_str()]
                    .into_iter()
                    .flat_map(|s| s.split(','))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if all.is_empty() {
                    "(no recipients)".to_string()
                } else {
                    format!("To {}", all.join(", "))
                }
            };
            let account = many_accounts
                .then(|| self.store.account_by_id(&entry.account_id))
                .flatten()
                .map(|a| a.label.clone());
            let button_h = theme.target(28.0);
            let actions = div()
                .pt(px(4.0))
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(
                    fl_button(
                        SharedString::from(format!("outbox-send-{id}")),
                        "Send now",
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .h(button_h)
                    .fl_disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.outbox_send_now(id, cx))),
                )
                .child(
                    fl_button(
                        SharedString::from(format!("outbox-edit-{id}")),
                        "Edit",
                        None,
                        ButtonVariant::Ghost,
                        theme,
                    )
                    .h(button_h)
                    .fl_disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.outbox_edit(id, cx))),
                )
                .child(
                    fl_button(
                        SharedString::from(format!("outbox-delete-{id}")),
                        "Delete",
                        None,
                        ButtonVariant::Ghost,
                        theme,
                    )
                    .h(button_h)
                    .text_color(theme.danger)
                    .fl_disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.outbox.confirm_delete = Some(id);
                        cx.notify();
                    })),
                );
            list = list.child(
                div()
                    .id(SharedString::from(format!("outbox-row-{id}")))
                    .w_full()
                    .px(px(pad))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .border_b_1()
                    .border_color(theme.line.opacity(0.45))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().w(px(6.0)).h(px(6.0)).flex_shrink_0().bg(tone_color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(theme.ink)
                                    .text_size(theme.text(filament_ui::TextStep::Ui))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(recipients),
                            )
                            .when_some(account, |row, label| {
                                row.child(fl_chip(label, false, theme).flex_shrink_0())
                            }),
                    )
                    .child(
                        div()
                            .pl(px(14.0))
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(theme.ink)
                            .text_size(theme.text(filament_ui::TextStep::Ui))
                            .child(entry.draft.subject.clone()),
                    )
                    .child(
                        div()
                            .pl(px(14.0))
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(tone_color)
                            .text_size(theme.text(filament_ui::TextStep::Value))
                            .font_family(filament_ui::FONT_MONO)
                            .child(state),
                    )
                    .when_some(detail, |col, detail| {
                        // A definite width, so the wrapped text is measured as painted.
                        col.child(
                            div()
                                .w_full()
                                .pl(px(14.0))
                                .text_color(theme.mute)
                                .text_size(theme.text(filament_ui::TextStep::Ui))
                                .line_height(theme.text_leading(filament_ui::TextStep::Ui))
                                .child(detail),
                        )
                    })
                    .child(div().pl(px(14.0)).child(actions)),
            );
        }
        Some(list.into_any_element())
    }

    pub(super) fn render_outbox_delete_confirm(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let subject = self
            .outbox
            .confirm_delete
            .and_then(|id| self.outbox.entries.iter().find(|e| e.id == id))
            .map(|e| e.draft.subject.trim().to_string())
            .unwrap_or_default();
        fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 440.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(20.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.text(filament_ui::TextStep::Body))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Delete this message?"),
                    )
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.text(filament_ui::TextStep::Ui))
                            .line_height(theme.text_leading(filament_ui::TextStep::Ui))
                            .child(format!(
                                "\u{201c}{subject}\u{201d} won't be sent, and it is not kept \
                                 anywhere else. This can't be undone."
                            )),
                    ),
            )
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(4.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        fl_button(
                            "btn-outbox-keep",
                            "Keep",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.outbox.confirm_delete = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        fl_button(
                            "btn-outbox-delete",
                            "Delete",
                            None,
                            ButtonVariant::Danger,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(id) = this.outbox.confirm_delete {
                                this.outbox_delete(id, cx);
                            }
                        })),
                    ),
            )
            .into_any_element()
    }
}

/// What `outbox_tick` sends at `now`: due rows not already on their way. The
/// sample inbox has no network to wait for, so what failed there stays put until
/// Send now.
fn due_rows(
    entries: &[OutboxEntry],
    in_flight: &HashSet<i64>,
    now: i64,
    demo: bool,
) -> Vec<OutboxEntry> {
    entries
        .iter()
        .filter(|e| e.is_due(now) && !in_flight.contains(&e.id))
        .filter(|e| !(demo && e.failure.is_some()))
        .cloned()
        .collect()
}

/// The sample Outbox: a message scheduled for `tomorrow`, one waiting for the
/// network and one the server refused, so each kind of row can be seen.
fn seed_demo_outbox(db: &MailDb, acc: &mail_core::Account, now: i64, tomorrow: Option<i64>) {
    let cfg = AccountConfig::imap_preset(acc.id.clone(), acc.email.clone());
    let samples: [(&str, &str, &str, Option<i64>); 3] = [
        (
            "priya@fieldnotes.example",
            "Quarterly numbers",
            "Hi Priya,\n\nThe quarter's figures are attached below. Happy to go through them on Friday.\n\nJordan",
            tomorrow,
        ),
        (
            "sam@harbor.example",
            "Re: Ferry times",
            "The 7:40 works for me. See you at the pier.",
            None,
        ),
        (
            "billing@oldvendor.example",
            "Invoice 1042",
            "Hello,\n\nPlease find the details of invoice 1042 below.\n\nThanks,\nJordan",
            None,
        ),
    ];
    for (n, (to, subject, body, send_at)) in samples.into_iter().enumerate() {
        let draft = SendDraft {
            account_id: acc.id.clone(),
            to: vec![to.to_string()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: subject.to_string(),
            body_text: body.to_string(),
            body_html: None,
            attachments: Vec::new(),
            in_reply_to: None,
            references: Vec::new(),
            identity: None,
            calendar: None,
        };
        let keep = OutboxDraft {
            to: to.to_string(),
            subject: subject.to_string(),
            body: body.to_string(),
            kind: "new".to_string(),
            ..Default::default()
        };
        let Ok(msg) = outbox::build_message(&cfg, &draft, keep, send_at) else {
            continue;
        };
        let Ok(id) = db.outbox_add(&msg, now - 600 + n as i64) else {
            continue;
        };
        let failure = match n {
            1 => Some((
                SendFailure::Unreachable,
                "network error: Connection refused (os error 111)",
                4,
            )),
            2 => Some((
                SendFailure::Rejected,
                "sending message over SMTP: permanent error (550): 5.1.1 <billing@oldvendor.example>: \
                 Recipient address rejected: User unknown in virtual mailbox table",
                1,
            )),
            _ => None,
        };
        if let Some((failure, text, tries)) = failure {
            for _ in 0..tries {
                let _ = db.outbox_claim(id);
                let _ = db.outbox_record_failure(id, failure, text, now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compose_snapshot() -> ComposeSnapshot {
        ComposeSnapshot {
            account_id: "acc".into(),
            to: "Ann <ann@example.org>".into(),
            cc: "cc@example.org".into(),
            bcc: "hidden@example.org".into(),
            show_cc: true,
            show_bcc: true,
            subject: "Plans".into(),
            body: "**See** you then".into(),
            rich_html: true,
            attachments: vec![PathBuf::from("/tmp/a b.pdf")],
            in_reply_to: Some("<parent@example.org>".into()),
            references: vec!["<root@example.org>".into(), "<parent@example.org>".into()],
            draft: Some(("acc".into(), "7".into())),
            kind: ComposeKind::ReplyAll,
            reply_thread: None,
            reply_suffix: None,
            reply_opened_rich: false,
            from: "me+work@example.org".into(),
        }
    }

    fn send_draft(snap: &ComposeSnapshot) -> SendDraft {
        SendDraft {
            account_id: snap.account_id.clone(),
            to: vec!["ann@example.org".into()],
            cc: vec!["cc@example.org".into()],
            bcc: vec!["hidden@example.org".into()],
            subject: snap.subject.clone(),
            body_text: snap.body.clone(),
            body_html: Some("<p><b>See</b> you then</p>".into()),
            attachments: snap.attachments.clone(),
            in_reply_to: snap.in_reply_to.clone(),
            references: snap.references.clone(),
            identity: None,
            calendar: None,
        }
    }

    fn entry(draft: OutboxDraft) -> OutboxEntry {
        OutboxEntry {
            id: 1,
            account_id: "acc".into(),
            message_id: "<m@example.org>".into(),
            envelope_from: "me@example.org".into(),
            recipients: Vec::new(),
            draft,
            send_at: None,
            state: OutboxState::Waiting,
            failure: None,
            last_error: None,
            attempts: 0,
            next_try: None,
            created: 0,
        }
    }

    #[test]
    fn edit_brings_back_the_composer_as_it_was() {
        let snap = compose_snapshot();
        let keep = keep_for_outbox(&send_draft(&snap), &SendOrigin::Compose(snap.clone()));
        let row = entry(keep);
        let back = snapshot_of(&row);
        assert_eq!(back.to, snap.to);
        assert_eq!(back.cc, snap.cc);
        assert_eq!(back.bcc, snap.bcc);
        assert_eq!((back.show_cc, back.show_bcc), (true, true));
        assert_eq!(back.subject, "Plans");
        assert_eq!(back.body, snap.body);
        assert!(back.rich_html);
        assert_eq!(back.attachments, snap.attachments);
        assert_eq!(back.in_reply_to, snap.in_reply_to);
        assert_eq!(back.references, snap.references);
        assert_eq!(back.kind, ComposeKind::ReplyAll);
        assert_eq!(back.from, snap.from);
        // The draft row it was written as went when it entered the Outbox.
        assert_eq!(back.draft, None);
        assert!(matches!(origin_of(&row), SendOrigin::Compose(_)));
    }

    #[test]
    fn a_quick_reply_is_recorded_as_one() {
        let snap = compose_snapshot();
        let origin = SendOrigin::QuickReply {
            thread_id: "acc::t1".into(),
            thread_key: Some("t1".into()),
            body: "Thanks!".into(),
            attachments: Vec::new(),
            full: None,
        };
        let keep = keep_for_outbox(&send_draft(&snap), &origin);
        assert_eq!(keep.kind, "reply");
        assert_eq!(keep.to, "ann@example.org");
        let SendOrigin::QuickReply {
            thread_id, body, ..
        } = origin_of(&entry(keep))
        else {
            panic!("not a quick reply");
        };
        assert_eq!((thread_id.as_str(), body.as_str()), ("acc::t1", "Thanks!"));
    }

    #[test]
    fn an_empty_subject_comes_back_empty() {
        let keep = OutboxDraft {
            subject: "(no subject)".into(),
            ..Default::default()
        };
        assert_eq!(snapshot_of(&entry(keep)).subject, "");
    }

    #[test]
    fn smtp_errors_read_short() {
        assert_eq!(
            short_error(
                "sending message over SMTP: permanent error (550): 5.1.1 <a@b.example>: User unknown"
            ),
            "5.1.1 <a@b.example>: User unknown"
        );
        assert_eq!(
            short_error("network error: timed out"),
            "network error: timed out"
        );
        let long = short_error(&"x".repeat(200));
        assert!(long.ends_with('…') && long.chars().count() == 65, "{long}");
    }

    #[test]
    fn the_sample_outbox_shows_each_kind_of_row_and_sends_nothing_by_itself() {
        let db = MailDb::open_in_memory().unwrap();
        let store = mail_core::mock::seed_store();
        let acc = store.accounts.first().unwrap();
        let now = 1_800_000_000;
        seed_demo_outbox(&db, acc, now, Some(now + 86_400));
        let rows = db.outbox_entries().unwrap();
        assert_eq!(rows.len(), 3);
        let by_subject = |s: &str| rows.iter().find(|e| e.draft.subject == s).unwrap().clone();
        let scheduled = by_subject("Quarterly numbers");
        assert!(scheduled.is_scheduled(now));
        let waiting = by_subject("Re: Ferry times");
        assert_eq!(
            (waiting.state, waiting.failure),
            (OutboxState::Waiting, Some(SendFailure::Unreachable))
        );
        let failed = by_subject("Invoice 1042");
        assert_eq!(failed.state, OutboxState::Failed);
        assert!(short_error(failed.last_error.as_deref().unwrap()).starts_with("5.1.1"));

        // Nothing goes on its own, even once the backoff has passed.
        let none = HashSet::new();
        assert!(due_rows(&rows, &none, now + 3_600, true).is_empty());
        // The scheduled one goes at its time.
        let due = due_rows(&rows, &none, now + 86_400, true);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, scheduled.id);
        // Send now on the one waiting for the network: it goes.
        assert!(db.outbox_send_now(waiting.id).unwrap());
        let rows = db.outbox_entries().unwrap();
        let due: Vec<i64> = due_rows(&rows, &none, now, true)
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(due, [waiting.id]);
        // Already on its way: not twice.
        assert!(due_rows(&rows, &HashSet::from([waiting.id]), now, true).is_empty());
        // The sample inbox's "send": claimed, sent, out of the Outbox.
        assert!(db.outbox_claim(waiting.id).unwrap());
        db.outbox_mark_sent(waiting.id).unwrap();
        assert!(db.outbox_remove(waiting.id).unwrap());
        assert_eq!(db.outbox_count().unwrap(), 2);
    }
}
