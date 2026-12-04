//! Work that must not be lost: drafts saved as the composer is edited and uploaded to
//! the server, replies typed in the reading pane, a delay before sent mail leaves so
//! Send can be undone, and the checks before the app quits.

use super::*;
use mail_core::drafts::{DraftContent, format_address_list, parse_address_list};
use mail_core::ReplyCompose;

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
    /// A reply opened from the reply box. It can return there.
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
                from: match self.compose_identity() {
                    Some(identity) => identity.address(),
                    None => Address::new(cfg.sender_name().unwrap_or(""), cfg.email.clone()),
                },
                to: parse_address_list(self.compose_to.as_str()),
                cc: parse_address_list(self.compose_cc.as_str()),
                bcc: parse_address_list(self.compose_bcc.as_str()),
                subject: self.compose_subject.as_str().trim().to_string(),
                body_text: self.compose_body.buffer.as_str().to_string(),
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
        if self.demo_mode || self.db.is_none() {
            return false;
        }
        let blank = self.compose_to.as_str().trim().is_empty()
            && self.compose_cc.as_str().trim().is_empty()
            && self.compose_bcc.as_str().trim().is_empty()
            && self.compose_subject.as_str().trim().is_empty()
            && self.compose_body.buffer.as_str().trim().is_empty()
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

    /// Save draft: keeps the composer open and says so. An expanded reply becomes
    /// an ordinary draft, so it is not also kept in the reply box.
    pub(super) fn save_compose_draft(&mut self, cx: &mut Context<Self>) {
        self.detach_expanded_reply();
        if self.demo_mode {
            self.set_status("Sample inbox: drafts are not stored");
        } else if self.persist_compose_draft(true, cx) {
            self.set_status("Draft saved");
        }
        cx.notify();
    }

    /// Save draft from the "Discard this message?" prompt: saves and closes.
    pub(super) fn save_and_close_compose(&mut self, cx: &mut Context<Self>) {
        self.detach_expanded_reply();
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
        self.drop_compose(cx);
        self.set_status("Discarded message");
        cx.notify();
    }

    /// Empties and closes the composer, removing its saved draft (and, for an
    /// expanded reply, the reply box's).
    pub(super) fn drop_compose(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = self.compose_reply_thread.clone() {
            self.clear_quick_reply_thread(&thread);
        }
        if let Some((account, row)) = self.compose_draft.take() {
            self.remove_draft(&account, &row, Some(cx));
        }
        self.clear_compose();
    }

    /// The composer as it is now, to send or to bring back.
    pub(super) fn compose_snapshot(&self) -> ComposeSnapshot {
        ComposeSnapshot {
            account_id: self.compose_account_id.clone(),
            to: self.compose_to.as_str().to_string(),
            cc: self.compose_cc.as_str().to_string(),
            bcc: self.compose_bcc.as_str().to_string(),
            show_cc: self.compose_show_cc,
            show_bcc: self.compose_show_bcc,
            subject: self.compose_subject.as_str().to_string(),
            body: self.compose_body.buffer.as_str().to_string(),
            rich_html: self.compose_rich_html,
            attachments: self.compose_attachments.clone(),
            in_reply_to: self.compose_in_reply_to.clone(),
            references: self.compose_references.clone(),
            draft: self.compose_draft.clone(),
            kind: self.compose_kind,
            reply_thread: self.compose_reply_thread.clone(),
            reply_suffix: self.compose_reply_suffix.clone(),
            reply_opened_rich: self.compose_reply_opened_rich,
            from: self.compose_sender.email.clone(),
        }
    }

    /// Saves the composer shortly after the last edit. An expanded reply is saved
    /// with the conversation's reply draft, not as a message in Drafts.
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
                if app.compose_reply_thread.is_some() {
                    app.persist_expanded_reply();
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
    /// as a draft first. A reply that was expanded goes back to its reply box.
    pub(super) fn park_open_compose(&mut self, cx: &mut Context<Self>) {
        if !self.compose_open {
            return;
        }
        if self.compose_reply_thread.is_some() {
            self.collapse_reply_composer(false, cx);
            return;
        }
        self.persist_compose_draft(true, cx);
        self.clear_compose();
    }

    // ---- signatures and quoting ---------------------------------------------------

    /// The signature of `from` (one of `account_id`'s addresses, empty for its own) as
    /// it ends a message: the `-- ` marker line, then the text.
    pub(super) fn signature_block(&self, account_id: &str, from: &str) -> Option<String> {
        self.identity_signature_block(account_id, from)
    }

    /// What a reply typed in the reading pane sends: the text, the signature, and the
    /// message it answers quoted below.
    pub(super) fn quick_reply_outgoing_body(&self, thread_id: &str, typed: &str) -> String {
        let Some(thread) = self.store.threads.iter().find(|t| t.id == thread_id) else {
            return typed.to_string();
        };
        let mut body = typed.to_string();
        let from = self.thread_reply_from(thread_id);
        if let Some(sig) = self.signature_block(&thread.account_id, &from) {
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

    pub(super) fn persist_reply_draft(
        &self,
        thread_id: &str,
        body: &str,
        atts: &[PathBuf],
        full: Option<&ReplyCompose>,
    ) {
        if self.demo_mode {
            return;
        }
        if let Some(db) = &self.db {
            let paths: Vec<String> = atts.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            let _ = db.save_reply_draft(
                thread_id,
                &self.quick_reply_account(thread_id),
                body,
                &paths,
                full,
            );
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
                self.quick_reply_full.as_ref(),
            );
        }
    }

    /// Writes the expanded reply back to the conversation's reply draft.
    fn persist_expanded_reply(&self) {
        let Some(thread_id) = self.compose_reply_thread.clone() else {
            return;
        };
        let returned = self.capture_expanded_reply();
        self.persist_reply_draft(
            &thread_id,
            &returned.body,
            &returned.attachments,
            returned.full.as_ref(),
        );
    }

    fn has_unsent_reply(&self) -> bool {
        !reply_is_blank(
            self.quick_reply_draft.as_str(),
            &self.quick_reply_attachments,
            self.quick_reply_full.as_ref(),
        ) || self.quick_reply_stashes.values().any(|stashed| {
            !reply_is_blank(stashed.body.as_str(), &stashed.attachments, stashed.full.as_ref())
        })
    }

    // ---- sending, with the undo window -----------------------------------------

    /// Sends now, or after the undo window when one is set. A message with a time
    /// (Send later) goes to the Outbox at once: Edit there takes it back.
    pub(super) fn queue_send(
        &mut self,
        cfg: AccountConfig,
        draft: SendDraft,
        origin: SendOrigin,
        cx: &mut Context<Self>,
    ) {
        if let Some(at) = self.outbox.schedule.take() {
            self.sends_in_flight += 1;
            self.put_in_outbox(cfg, draft, origin, Some(at), cx);
            return;
        }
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

    /// The undo window has passed: the message goes to the Outbox, which sends it.
    fn start_send(&mut self, send: PendingSend, cx: &mut Context<Self>) {
        self.sends_in_flight += 1;
        self.set_status(format!("Sending via {}…", send.cfg.label));
        cx.notify();
        self.put_in_outbox(send.cfg, send.draft, send.origin, None, cx);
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
        self.invite_answer_unsent(draft);
        match origin {
            SendOrigin::Compose(snap) => {
                let busy = self.compose_open
                    && !(self.compose_to.is_empty() && self.compose_body.buffer.is_empty());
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
            SendOrigin::QuickReply {
                thread_id,
                body,
                attachments,
                full,
                ..
            } => {
                self.reload_store_from_db(cx);
                let same = self.selected_thread_id.as_deref() == Some(thread_id.as_str());
                if same
                    && reply_is_blank(
                        self.quick_reply_draft.as_str(),
                        &self.quick_reply_attachments,
                        self.quick_reply_full.as_ref(),
                    )
                {
                    self.quick_reply_draft.set_text(body);
                    self.quick_reply_attachments = attachments;
                    self.quick_reply_full = full;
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

    /// Whether the app may quit now. Held mail goes to the Outbox first (the quit
    /// follows once it is stored there; the next start sends it if this one could
    /// not); an edited message or reply is saved, and when that is impossible the
    /// person is asked.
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
                self.set_status("Putting mail in the Outbox · quitting when it is stored");
                cx.notify();
                return false;
            }
        }
        let mut kept = true;
        // An expanded reply belongs to the reply box. Fold it back before saving,
        // so quitting does not also file it as a draft message.
        let expanded = self.compose_reply_thread.clone();
        if let Some(id) = expanded {
            let returned = self.capture_expanded_reply();
            self.install_returned_reply(&id, returned);
            if let Some((account, row)) = self.compose_draft.take() {
                self.remove_draft(&account, &row, None);
            }
        }
        if self.compose_open && self.compose_reply_thread.is_none() && !self.compose_is_untouched() {
            kept &= self.persist_compose_draft(false, cx);
        }
        if self.has_unsent_reply() {
            kept &= !self.demo_mode && self.db.is_some();
            if kept {
                self.persist_current_quick_reply();
                for (id, stashed) in &self.quick_reply_stashes {
                    self.persist_reply_draft(id, stashed.body.as_str(), &stashed.attachments, stashed.full.as_ref());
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
        let unsent_compose =
            self.compose_open && self.compose_reply_thread.is_none() && !self.compose_is_untouched();
        let what = match (unsent_compose, self.has_unsent_reply()) {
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
            self.quick_reply_stashes.insert(
                r.thread_id,
                StashedReply {
                    body: TextBuffer::from_text(r.body),
                    attachments: atts,
                    full: r.compose,
                },
            );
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

/// A reply put aside while another conversation is open.
pub(super) struct StashedReply {
    pub body: TextBuffer,
    pub attachments: Vec<PathBuf>,
    pub full: Option<ReplyCompose>,
}

/// Nothing would be lost by dropping this reply.
pub(super) fn reply_is_blank(body: &str, attachments: &[PathBuf], full: Option<&ReplyCompose>) -> bool {
    body.trim().is_empty() && attachments.is_empty() && full.is_none()
}

/// Splits a composer body into the reply-box text and the signature/quote that
/// still follows it. `suffix` of `None` in the result means the quote was edited,
/// so the body is the whole message.
pub(super) fn collapse_reply_text(body: &str, suffix: Option<&str>) -> (String, Option<String>) {
    match suffix {
        Some(suffix) if body.ends_with(suffix) => {
            let typed = &body[..body.len() - suffix.len()];
            (typed.to_string(), Some(suffix.to_string()))
        }
        _ => (body.to_string(), None),
    }
}

/// Whether the full composer's recipients or subject differ from a plain reply.
pub(super) fn reply_headers_differ(
    account: &str,
    to: &str,
    cc: &str,
    bcc: &str,
    subject: &str,
    plain_account: &str,
    plain_to: &str,
    plain_subject: &str,
) -> bool {
    account != plain_account
        || !super::recipients::canonical(to)
            .eq_ignore_ascii_case(super::recipients::canonical(plain_to))
        || !cc.trim().is_empty()
        || !bcc.trim().is_empty()
        || subject.trim() != plain_subject.trim()
}

/// Whether collapsing should remember the full composer, instead of going back
/// to a plain reply that rebuilds the quote itself.
pub(super) fn keep_expanded_reply(
    verbatim: bool,
    headers_differ: bool,
    format_changed: bool,
    text_blank: bool,
    has_attachments: bool,
) -> bool {
    // Deleting the whole message, quote included, leaves a fresh reply box.
    if text_blank && !has_attachments && !headers_differ && !format_changed {
        return false;
    }
    verbatim || headers_differ || format_changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsing_keeps_typed_text_and_an_untouched_quote() {
        let suffix = "\n\n-- \nSam\n\nOn Monday, Sam wrote:\n> hi";
        let body = format!("Thanks{suffix}");
        let (typed, kept) = collapse_reply_text(&body, Some(suffix));
        assert_eq!(typed, "Thanks");
        assert_eq!(kept.as_deref(), Some(suffix));
    }

    #[test]
    fn editing_the_quote_keeps_the_whole_message() {
        let body = "Thanks\n\n> hi\n> and more";
        let (typed, kept) = collapse_reply_text(body, Some("\n\n> hi"));
        assert_eq!(typed, body);
        assert!(kept.is_none());
    }

    #[test]
    fn an_empty_suffix_returns_the_text_unchanged() {
        let (typed, kept) = collapse_reply_text("Hi", Some(""));
        assert_eq!(typed, "Hi");
        assert_eq!(kept.as_deref(), Some(""));
    }

    #[test]
    fn plain_reply_headers_notice_cc_subject_and_recipient() {
        assert!(!reply_headers_differ("a", "sam@x.com", "", "", "Re: Hi", "a", "sam@x.com", "Re: Hi"));
        assert!(!reply_headers_differ("a", " Sam@X.com ", "", "", "Re: Hi", "a", "sam@x.com", "Re: Hi"));
        // The address made a chip (a separator after it) is the same reply.
        assert!(!reply_headers_differ("a", "sam@x.com, ", "", "", "Re: Hi", "a", "sam@x.com", "Re: Hi"));
        assert!(reply_headers_differ("a", "sam@x.com", "cc@x.com", "", "Re: Hi", "a", "sam@x.com", "Re: Hi"));
        assert!(reply_headers_differ("a", "other@x.com", "", "", "Re: Hi", "a", "sam@x.com", "Re: Hi"));
        assert!(reply_headers_differ("a", "sam@x.com", "", "hidden@x.com", "Re: Hi", "a", "sam@x.com", "Re: Hi"));
        assert!(reply_headers_differ("a", "sam@x.com", "", "", "Hello", "a", "sam@x.com", "Re: Hi"));
        assert!(reply_headers_differ("b", "sam@x.com", "", "", "Re: Hi", "a", "sam@x.com", "Re: Hi"));
    }

    #[test]
    fn a_round_trip_without_edits_stays_a_plain_reply() {
        assert!(!keep_expanded_reply(false, false, false, false, false));
        assert!(!keep_expanded_reply(false, false, false, false, true));
        assert!(keep_expanded_reply(true, false, false, false, false));
        assert!(keep_expanded_reply(false, true, false, true, false));
        assert!(keep_expanded_reply(false, false, true, false, false));
        // Deleting everything, including the quote, leaves the box empty.
        assert!(!keep_expanded_reply(true, false, false, true, false));
        // Attachments stay even after the quote was removed.
        assert!(keep_expanded_reply(true, false, false, true, true));
    }
}
