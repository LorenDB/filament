//! Work that must not be lost: drafts saved as the composer is edited and uploaded to
//! the server, replies typed in the reading pane, a delay before sent mail leaves so
//! Send can be undone, and the checks before the app quits.

use super::*;
use mail_core::drafts::{DraftContent, format_address_list, parse_address_list};

/// How long after the last edit the composer is saved as a draft.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(2500);
/// Past this much attachment data a draft is saved only when asked (Save draft,
/// closing, quitting), not after every pause in typing.
const AUTOSAVE_ATTACHMENT_LIMIT: u64 = 4 * 1024 * 1024;

/// A sent message held back for the undo window.
pub(super) struct PendingSend {
    pub id: u64,
    pub cfg: AccountConfig,
    pub draft: SendDraft,
    pub origin: SendOrigin,
}

/// What the composer is for; names its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ComposeKind {
    #[default]
    New,
    Reply,
    ReplyAll,
    Forward,
    Draft,
}

impl ComposeKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::New => "New message",
            Self::Reply => "Reply",
            Self::ReplyAll => "Reply all",
            Self::Forward => "Forward",
            Self::Draft => "Draft",
        }
    }
}

impl MailApp {
    fn compose_is_untouched(&self) -> bool {
        self.compose_draft.is_none() && !self.compose_dirty()
    }

    /// The composer as a draft to store, with the account it is written from.
    fn compose_draft_content(&self) -> Option<(String, DraftContent)> {
        let cfg = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == self.compose_account_id)?;
        let attachments = self
            .compose_attachments
            .iter()
            .filter_map(|p| imap_smtp::read_attachments_from_paths(std::slice::from_ref(p)).ok())
            .flatten()
            .collect();
        Some((
            cfg.id.clone(),
            DraftContent {
                from: Address::new(cfg.sender_name().unwrap_or(""), cfg.email.clone()),
                to: parse_address_list(self.compose_to.as_str()),
                cc: parse_address_list(self.compose_cc.as_str()),
                bcc: parse_address_list(self.compose_bcc.as_str()),
                subject: self.compose_subject.as_str().trim().to_string(),
                body_text: self.compose_body.as_str().to_string(),
                attachments,
                in_reply_to: self.compose_in_reply_to.clone(),
                references: self.compose_references.clone(),
            },
        ))
    }

    /// Writes the composer to the cache as a draft, replacing its earlier version,
    /// and queues the upload to the server. An untouched composer isn't saved, and an
    /// emptied one removes its draft. Returns false when the draft could not be kept
    /// (the sample inbox has no cache).
    pub(super) fn persist_compose_draft(&mut self, reload: bool, cx: &mut Context<Self>) -> bool {
        if self.compose_is_untouched() {
            return true;
        }
        let Some(db) = self.db.as_mut().filter(|_| !self.demo_mode) else {
            return false;
        };
        let blank = self.compose_to.as_str().trim().is_empty()
            && self.compose_cc.as_str().trim().is_empty()
            && self.compose_bcc.as_str().trim().is_empty()
            && self.compose_subject.as_str().trim().is_empty()
            && self.compose_body.as_str().trim().is_empty()
            && self.compose_attachments.is_empty();
        if blank {
            if let Some((account, row)) = self.compose_draft.take() {
                self.remove_draft(&account, &row, reload.then_some(cx));
            }
            self.compose_saved = None;
            return true;
        }
        let fingerprint = self.compose_fingerprint();
        if self.compose_saved == Some(fingerprint) {
            return true;
        }
        let Some((account, content)) = self.compose_draft_content() else {
            return false;
        };
        // A draft moved to another From account starts over there.
        if let Some((old_account, row)) = self.compose_draft.clone()
            && old_account != account
        {
            self.compose_draft = None;
            self.remove_draft(&old_account, &row, None);
        }
        let replaces = self.compose_draft.as_ref().map(|(_, row)| row.clone());
        let Some(db) = self.db.as_mut() else {
            return false;
        };
        match db.save_local_draft(&account, replaces.as_deref(), content) {
            Ok(saved) => {
                self.compose_draft = Some((account.clone(), saved.id));
                self.compose_saved = Some(fingerprint);
                self.submit_imap(
                    &account,
                    ImapCommand::SaveDraft {
                        message_id: saved.message_id,
                        replaces: saved.replaced_server,
                    },
                );
                if reload {
                    self.reload_threads_only();
                }
                true
            }
            Err(err) => {
                self.set_error(format!("Could not save the draft: {err:#}"));
                false
            }
        }
    }

    /// Reloads conversations from the cache without touching the selection logic that
    /// a full reload runs (used while a draft is being written).
    fn reload_threads_only(&mut self) {
        if let Some(db) = &self.db
            && let Ok(threads) = db.load_threads()
        {
            self.store.threads = threads;
        }
    }

    /// Removes a cached draft and its server copies.
    pub(super) fn remove_draft(
        &mut self,
        account: &str,
        row_id: &str,
        reload: Option<&mut Context<Self>>,
    ) {
        let Some(db) = self.db.as_mut() else { return };
        if let Ok(refs) = db.discard_draft(account, row_id) {
            for ((account_id, mailbox), uids) in group_by_mailbox(
                refs.into_iter().map(|(mb, uid)| (account.to_string(), mb, uid)),
            ) {
                self.submit_imap(&account_id, ImapCommand::Delete { mailbox, uids });
            }
        }
        if reload.is_some() {
            self.reload_threads_only();
        }
    }

    /// Save draft: keeps the composer open and says so.
    pub(super) fn save_compose_draft(&mut self, cx: &mut Context<Self>) {
        if self.demo_mode {
            self.set_status("Sample inbox: drafts are not stored");
        } else if self.persist_compose_draft(true, cx) {
            self.set_status("Draft saved");
        }
        cx.notify();
    }

    /// Save draft from the "Discard this message?" prompt: saves and closes.
    pub(super) fn save_and_close_compose(&mut self, cx: &mut Context<Self>) {
        if self.demo_mode {
            self.set_status("Sample inbox: drafts are not stored");
            self.clear_compose();
        } else if self.persist_compose_draft(true, cx) {
            self.clear_compose();
            self.set_status("Draft saved to Drafts");
        }
        cx.notify();
    }

    /// Throws the open composer away, along with its saved draft.
    pub(super) fn discard_compose(&mut self, cx: &mut Context<Self>) {
        if let Some((account, row)) = self.compose_draft.take() {
            self.remove_draft(&account, &row, Some(cx));
        }
        self.clear_compose();
        self.set_status("Discarded message");
        cx.notify();
    }

    /// Saves the composer shortly after the last edit.
    pub(super) fn autosave_compose_soon(&mut self, cx: &mut Context<Self>) {
        if !self.compose_open || self.demo_mode {
            return;
        }
        self.autosave_generation += 1;
        let generation = self.autosave_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTOSAVE_DELAY).await;
            let _ = this.update(cx, |app, cx| {
                if app.autosave_generation != generation || !app.compose_open {
                    return;
                }
                if total_attachment_bytes(&app.compose_attachments) > AUTOSAVE_ATTACHMENT_LIMIT {
                    return;
                }
                app.persist_compose_draft(false, cx);
            });
        })
        .detach();
    }

    /// Opens a different message in the composer: an edited one in the way is kept
    /// as a draft first.
    pub(super) fn park_open_compose(&mut self, cx: &mut Context<Self>) {
        if self.compose_open {
            self.persist_compose_draft(true, cx);
            self.clear_compose();
        }
    }

    // ---- signatures and quoting ---------------------------------------------------

    /// The account's signature as it ends a message: the `-- ` marker line, then the text.
    pub(super) fn signature_block(&self, account_id: &str) -> Option<String> {
        let sig = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == account_id)?
            .signature_text()?;
        Some(format!("-- \n{sig}"))
    }

    /// What a reply typed in the reading pane sends: the text, the signature, and the
    /// message it answers quoted below.
    pub(super) fn quick_reply_outgoing_body(&self, thread_id: &str, typed: &str) -> String {
        let Some(thread) = self.store.threads.iter().find(|t| t.id == thread_id) else {
            return typed.to_string();
        };
        let mut body = typed.to_string();
        if let Some(sig) = self.signature_block(&thread.account_id) {
            body.push_str("\n\n");
            body.push_str(&sig);
        }
        let self_emails = self.store.self_emails(&thread.account_id);
        if let Some(quote) = thread.reply_quote(&self_emails) {
            body.push_str("\n\n");
            body.push_str(&quote);
        }
        body
    }

    // ---- quick reply -----------------------------------------------------------

    pub(super) fn quick_reply_account(&self, thread_id: &str) -> String {
        self.store
            .threads
            .iter()
            .find(|t| t.id == thread_id)
            .map(|t| t.account_id.clone())
            .unwrap_or_default()
    }

    pub(super) fn persist_reply_draft(&self, thread_id: &str, body: &str, atts: &[PathBuf]) {
        if self.demo_mode {
            return;
        }
        if let Some(db) = &self.db {
            let paths: Vec<String> = atts.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            let _ = db.save_reply_draft(thread_id, &self.quick_reply_account(thread_id), body, &paths);
        }
    }

    pub(super) fn forget_reply_draft(&self, thread_id: &str) {
        if let Some(db) = &self.db {
            let _ = db.delete_reply_draft(thread_id);
        }
    }

    /// Saves the reply being typed in the open conversation shortly after the last edit.
    pub(super) fn autosave_quick_reply_soon(&mut self, cx: &mut Context<Self>) {
        if self.demo_mode || self.selected_thread_id.is_none() {
            return;
        }
        self.reply_autosave_generation += 1;
        let generation = self.reply_autosave_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTOSAVE_DELAY).await;
            let _ = this.update(cx, |app, _| {
                if app.reply_autosave_generation == generation {
                    app.persist_current_quick_reply();
                }
            });
        })
        .detach();
    }

    pub(super) fn persist_current_quick_reply(&self) {
        if let Some(id) = &self.selected_thread_id {
            self.persist_reply_draft(
                id,
                self.quick_reply_draft.as_str(),
                &self.quick_reply_attachments,
            );
        }
    }

    fn has_unsent_reply(&self) -> bool {
        !self.quick_reply_draft.as_str().trim().is_empty()
            || !self.quick_reply_attachments.is_empty()
            || self
                .quick_reply_stashes
                .values()
                .any(|(b, a)| !b.as_str().trim().is_empty() || !a.is_empty())
    }

    // ---- sending, with the undo window -----------------------------------------

    /// Sends now, or after the undo window when one is set.
    pub(super) fn queue_send(
        &mut self,
        cfg: AccountConfig,
        draft: SendDraft,
        origin: SendOrigin,
        cx: &mut Context<Self>,
    ) {
        let delay = if self.demo_mode { 0 } else { self.config.undo_send_seconds };
        let id = self.next_send_id;
        self.next_send_id += 1;
        let send = PendingSend { id, cfg, draft, origin };
        if delay == 0 {
            self.start_send(send, cx);
            return;
        }
        self.pending_sends.push(send);
        self.set_status_undo(
            format!("Sending in {delay} seconds"),
            UndoAction::Send { id },
        );
        if let Some(toast) = self.toasts.last_mut() {
            toast.ttl = Duration::from_secs(u64::from(delay));
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(u64::from(delay)))
                .await;
            let _ = this.update(cx, |app, cx| app.release_send(id, cx));
        })
        .detach();
    }

    /// Hands a held message to SMTP.
    pub(super) fn release_send(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(pos) = self.pending_sends.iter().position(|s| s.id == id) {
            let send = self.pending_sends.remove(pos);
            self.toasts
                .retain(|t| !matches!(t.undo, Some(UndoAction::Send { id: i }) if i == id));
            self.start_send(send, cx);
        }
    }

    fn start_send(&mut self, send: PendingSend, cx: &mut Context<Self>) {
        self.sends_in_flight += 1;
        self.set_status(format!("Sending via {}…", send.cfg.label));
        cx.notify();
        self.spawn_smtp_send(send.cfg, send.draft, send.origin, cx);
    }

    /// Undo while a message is held: it comes back to where it was written.
    pub(super) fn cancel_send(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(pos) = self.pending_sends.iter().position(|s| s.id == id) else {
            return;
        };
        let send = self.pending_sends.remove(pos);
        match self.return_unsent(&send.cfg, &send.draft, send.origin, cx) {
            Unsent::Composer => self.set_status("Not sent · back in the composer"),
            Unsent::Reply => self.set_status("Not sent · back in the reply box"),
            Unsent::Drafts => self.set_status("Not sent · saved to Drafts"),
        }
    }

    /// Gives a message that was not sent back to the person: to the composer or reply
    /// box when it is free, else kept as a draft.
    pub(super) fn return_unsent(
        &mut self,
        cfg: &AccountConfig,
        draft: &SendDraft,
        origin: SendOrigin,
        cx: &mut Context<Self>,
    ) -> Unsent {
        match origin {
            SendOrigin::Compose(snap) => {
                let busy = self.compose_open
                    && !(self.compose_to.is_empty() && self.compose_body.is_empty());
                if busy {
                    // The message stays as the draft it already is.
                    if snap.draft.is_none() {
                        self.save_failed_send_as_draft(cfg, draft);
                    }
                    Unsent::Drafts
                } else {
                    self.restore_compose(snap);
                    Unsent::Composer
                }
            }
            SendOrigin::QuickReply { thread_id, body, attachments, .. } => {
                self.reload_store_from_db(cx);
                let same = self.selected_thread_id.as_deref() == Some(thread_id.as_str());
                if same && self.quick_reply_draft.is_empty() && self.quick_reply_attachments.is_empty() {
                    self.quick_reply_draft.set_text(body);
                    self.quick_reply_attachments = attachments;
                    self.active_input = ActiveInput::QuickReply;
                    self.reply_scroll.scroll_to_bottom();
                    self.persist_current_quick_reply();
                    Unsent::Reply
                } else {
                    self.save_failed_send_as_draft(cfg, draft);
                    Unsent::Drafts
                }
            }
        }
    }

    /// After a send finishes: quits if a quit was waiting for the last one.
    pub(super) fn quit_if_idle(&mut self, cx: &mut Context<Self>) {
        if self.quit_when_idle && self.sends_in_flight == 0 && self.pending_sends.is_empty() {
            self.quit_when_idle = false;
            if self.request_quit(cx) {
                cx.quit();
            }
        }
    }

    // ---- quitting ----------------------------------------------------------------

    /// Whether the app may quit now. Held mail is sent first (the quit follows when
    /// it is out); an edited message or reply is saved, and when that is impossible
    /// the person is asked.
    pub(crate) fn request_quit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.quit_prompt {
            // Asked already, and answered by the dialog.
            return false;
        }
        if !self.pending_sends.is_empty() || self.sends_in_flight > 0 {
            if self.quit_when_idle {
                // A second request while the first still waits: do not hold the person up.
                self.quit_when_idle = false;
            } else {
                self.quit_when_idle = true;
                let held: Vec<u64> = self.pending_sends.iter().map(|s| s.id).collect();
                for id in held {
                    self.release_send(id, cx);
                }
                self.set_status("Finishing sending · quitting when it is out");
                cx.notify();
                return false;
            }
        }
        let mut kept = true;
        if self.compose_open && !self.compose_is_untouched() {
            kept &= self.persist_compose_draft(false, cx);
        }
        if self.has_unsent_reply() {
            kept &= !self.demo_mode && self.db.is_some();
            if kept {
                self.persist_current_quick_reply();
                for (id, (body, atts)) in &self.quick_reply_stashes {
                    self.persist_reply_draft(id, body.as_str(), atts);
                }
            }
        }
        if !kept {
            self.quit_prompt = true;
            self.active_input = ActiveInput::None;
            cx.notify();
            return false;
        }
        self.flush_held_moves();
        self.save_window_state();
        true
    }

    /// Quits, discarding what the person was asked about.
    pub(super) fn confirm_quit(&mut self, cx: &mut Context<Self>) {
        self.quit_prompt = false;
        self.flush_held_moves();
        self.save_window_state();
        cx.quit();
    }

    pub(super) fn render_quit_confirm(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let what = match (self.compose_open && !self.compose_is_untouched(), self.has_unsent_reply()) {
            (true, true) => "an unsent message and an unsent reply",
            (true, false) => "an unsent message",
            _ => "an unsent reply",
        };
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
                            .text_size(theme.sz(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Quit without saving?"),
                    )
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(14.0))
                            .line_height(theme.sz(20.0))
                            .child(format!(
                                "You have {what} that can't be saved here. Quitting will lose it."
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
                        fl_button("btn-quit-stay", "Keep working", None, ButtonVariant::Secondary, theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.quit_prompt = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        fl_button("btn-quit-confirm", "Quit and discard", None, ButtonVariant::Danger, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_quit(cx))),
                    ),
            )
            .into_any_element()
    }

    /// Uploads cached drafts the server doesn't have yet (saved offline, or interrupted
    /// by quitting). Harmless for a draft already uploaded.
    pub(super) fn upload_pending_drafts(&mut self) {
        if self.demo_mode {
            return;
        }
        let Some(db) = &self.db else { return };
        let mut jobs = Vec::new();
        for cfg in &self.config.accounts {
            if let Ok(ids) = db.unuploaded_drafts(&cfg.id) {
                for message_id in ids {
                    jobs.push((cfg.id.clone(), message_id));
                }
            }
        }
        for (account, message_id) in jobs {
            self.submit_imap(&account, ImapCommand::SaveDraft { message_id, replaces: Vec::new() });
        }
    }

    pub(super) fn load_reply_drafts(&mut self) {
        let Some(db) = &self.db else { return };
        for r in db.load_reply_drafts().unwrap_or_default() {
            let atts = r.attachments.iter().map(PathBuf::from).filter(|p| p.is_file()).collect();
            self.quick_reply_stashes
                .insert(r.thread_id, (TextBuffer::from_text(r.body), atts));
        }
    }

    /// Fields for a draft being reopened: the address text and the body as typed.
    pub(super) fn draft_fields(&self, msg: &Message) -> (String, String, String, String) {
        let saved = self.db.as_ref().and_then(|d| d.draft_text(&msg.id).ok().flatten());
        let body = saved
            .as_ref()
            .map(|d| d.body.clone())
            .unwrap_or_else(|| Self::plain_text_of_message(msg));
        let bcc = saved.map(|d| format_address_list(&d.bcc)).unwrap_or_else(|| format_address_list(&msg.bcc));
        (
            format_address_list(&msg.to),
            format_address_list(&msg.cc),
            bcc,
            body,
        )
    }
}

/// Where a message that did not go out ended up.
pub(super) enum Unsent {
    Composer,
    Reply,
    Drafts,
}
