//! Unsubscribing from a mailing list: the header link, the confirm dialog and
//! doing it. Nothing is contacted until the person confirms in the dialog.

use super::selection::check_mark;
use super::*;
use mail_core::unsubscribe::{self, MailtoTarget, UnsubscribeMethod};

/// The confirm dialog for one message's list.
pub(super) struct UnsubscribeDialog {
    account_id: String,
    /// Lowercase address of the sender, what "Unsubscribed" is remembered for.
    sender: String,
    sender_name: String,
    /// The list's name, else the sender's, else its domain.
    list: String,
    method: UnsubscribeMethod,
    /// Where a request goes (or the page opens).
    host: String,
    /// The address the list will hear about.
    address: String,
    account_label: String,
    in_junk: bool,
    /// Existing conversations from this sender that Archive would move.
    archivable: usize,
    archive_existing: bool,
}

/// The sender's list for toasts and the dialog's title.
fn list_name(msg: &Message) -> String {
    if let Some(name) = msg.unsubscribe.as_ref().and_then(|u| u.list_name.clone()) {
        return name;
    }
    if let Some(name) = msg
        .from
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        return name.to_string();
    }
    msg.from
        .email
        .rsplit_once('@')
        .map_or_else(|| msg.from.email.clone(), |(_, domain)| domain.to_string())
}

fn host_of(method: &UnsubscribeMethod) -> String {
    match method {
        UnsubscribeMethod::OneClick { url } | UnsubscribeMethod::Web { url } => {
            unsubscribe::uri_host(url).unwrap_or_else(|| "the sender".to_string())
        }
        UnsubscribeMethod::Mail(target) => target
            .to
            .rsplit_once('@')
            .map_or_else(|| target.to.clone(), |(_, domain)| domain.to_string()),
    }
}

impl MailApp {
    /// Whether this message's header and menu may offer Unsubscribe at all:
    /// a method Filament uses, on mail that was received.
    pub(super) fn unsubscribe_method(&self, msg: &Message) -> Option<UnsubscribeMethod> {
        if matches!(msg.folder, FolderRole::Sent | FolderRole::Drafts) {
            return None;
        }
        msg.unsubscribe.as_ref()?.method()
    }

    fn sender_key(msg: &Message) -> String {
        msg.from.email.trim().to_ascii_lowercase()
    }

    fn account_of_message(&self, message_id: &str) -> Option<String> {
        self.store
            .threads
            .iter()
            .find(|t| t.messages.iter().any(|m| m.id == message_id))
            .map(|t| t.account_id.clone())
    }

    pub(super) fn is_unsubscribed(&self, account_id: &str, msg: &Message) -> bool {
        self.unsubscribed
            .contains(&(account_id.to_string(), Self::sender_key(msg)))
    }

    /// Conversations in the Inbox that hold nothing but mail from `sender`.
    fn archivable_from(&self, account_id: &str, sender: &str) -> Vec<String> {
        self.store
            .threads
            .iter()
            .filter(|t| {
                t.account_id == account_id
                    && t.in_folder(FolderRole::Inbox)
                    && t.messages.iter().all(|m| {
                        m.from.email.trim().eq_ignore_ascii_case(sender)
                            && !matches!(m.folder, FolderRole::Sent | FolderRole::Drafts)
                    })
            })
            .map(|t| t.id.clone())
            .collect()
    }

    /// The header's small button, or the quiet "Unsubscribed" once it is done.
    /// Not shown in Junk: unsubscribing there tells a spammer the address is read
    /// (the message menu still offers it, with that warning).
    pub(super) fn unsubscribe_header_control(
        &self,
        msg: &Message,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.unsubscribe_method(msg)?;
        if msg.folder == FolderRole::Junk {
            return None;
        }
        let account_id = self.account_of_message(&msg.id)?;
        if self.is_unsubscribed(&account_id, msg) {
            return Some(
                div()
                    .flex_shrink_0()
                    .text_color(theme.mute)
                    .text_size(theme.sz(12.0))
                    .child("Unsubscribed")
                    .into_any_element(),
            );
        }
        let message_id = msg.id.clone();
        Some(
            fl_button(
                SharedString::from(format!("unsubscribe-{}", msg.id)),
                "Unsubscribe",
                None,
                ButtonVariant::Ghost,
                theme,
            )
            .flex_shrink_0()
            .h(theme.target(32.0))
            .my(px(-5.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_unsubscribe_dialog(message_id.clone(), cx);
            }))
            .into_any_element(),
        )
    }

    /// Opens the confirm dialog for `message_id`.
    pub(super) fn open_unsubscribe_dialog(&mut self, message_id: String, cx: &mut Context<Self>) {
        let Some(msg) = self.find_message(&message_id).cloned() else {
            return;
        };
        let Some(method) = self.unsubscribe_method(&msg) else {
            return;
        };
        let Some(account_id) = self.account_of_message(&message_id) else {
            return;
        };
        let sender = Self::sender_key(&msg);
        let (mut address, account_label) = self
            .store
            .account_by_id(&account_id)
            .map(|a| (a.email.clone(), a.label.clone()))
            .unwrap_or_default();
        // The alias the list mail came to, which is the address on the list.
        let alias = self.reply_from(&account_id, Some(&msg));
        if !alias.is_empty() {
            address = alias;
        }
        let archivable = self.archivable_from(&account_id, &sender).len();
        self.unsubscribe_dialog = Some(UnsubscribeDialog {
            host: host_of(&method),
            list: list_name(&msg),
            sender_name: msg.from.display_short().to_string(),
            in_junk: msg.folder == FolderRole::Junk,
            account_id,
            sender,
            method,
            address,
            account_label,
            archivable,
            archive_existing: false,
        });
        self.active_input = ActiveInput::None;
        self.close_context_menu(cx);
        cx.notify();
    }

    /// The dialog's confirm: does it, off the UI thread where it needs the network.
    pub(super) fn confirm_unsubscribe(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.unsubscribe_dialog.take() else {
            return;
        };
        cx.notify();
        let list = dialog.list.clone();
        match dialog.method.clone() {
            UnsubscribeMethod::Web { url } => {
                if self.demo_mode {
                    self.set_status(format!("Would open {} in your browser (demo)", dialog.host));
                    return;
                }
                // The person finishes in the browser; Filament can't tell if they do.
                match super::context_menu::xdg_open(&url) {
                    Ok(()) => self.set_status(format!(
                        "Opened {} in your browser to finish unsubscribing from {list}",
                        dialog.host
                    )),
                    Err(err) => self.set_error(format!("Could not open {}: {err}", dialog.host)),
                }
            }
            UnsubscribeMethod::OneClick { url } => {
                if self.demo_mode {
                    self.unsubscribe_done(dialog, cx);
                    return;
                }
                self.set_status(format!("Unsubscribing from {list}…"));
                let job = run_blocking("unsubscribe", move || unsubscribe::one_click_post(&url));
                cx.spawn(async move |this, cx| {
                    let result = job.await.and_then(|r| r);
                    let _ = this.update(cx, |app, cx| match result {
                        Ok(()) => app.unsubscribe_done(dialog, cx),
                        Err(err) => app.unsubscribe_failed(&list, &err, cx),
                    });
                })
                .detach();
            }
            UnsubscribeMethod::Mail(target) => {
                if self.demo_mode {
                    self.unsubscribe_done(dialog, cx);
                    return;
                }
                self.send_unsubscribe_mail(dialog, target, cx);
            }
        }
    }

    fn unsubscribe_failed(&mut self, list: &str, err: &str, cx: &mut Context<Self>) {
        self.set_error(format!("Could not unsubscribe from {list}: {err}"));
        cx.notify();
    }

    /// Sends the list's `mailto:` request from the account the mail came to,
    /// through SMTP like any message; the copy lands in Sent.
    fn send_unsubscribe_mail(
        &mut self,
        dialog: UnsubscribeDialog,
        target: MailtoTarget,
        cx: &mut Context<Self>,
    ) {
        let Some(cfg) = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == dialog.account_id)
            .cloned()
        else {
            self.unsubscribe_failed(&dialog.list, "that account is no longer set up", cx);
            return;
        };
        let draft = SendDraft {
            account_id: cfg.id.clone(),
            to: vec![target.to],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: target.subject.unwrap_or_else(|| "unsubscribe".to_string()),
            body_text: target
                .body
                .unwrap_or_else(|| "Please unsubscribe this address from your list.".to_string()),
            body_html: None,
            attachments: Vec::new(),
            references: Vec::new(),
            in_reply_to: None,
            identity: cfg.alias_identity(&dialog.address),
            calendar: None,
        };
        self.sends_in_flight += 1;
        self.set_status(format!(
            "Unsubscribing from {} via {}…",
            dialog.list, cfg.label
        ));
        let (send_cfg, send_draft) = (cfg.clone(), draft.clone());
        let job = run_blocking(
            "unsubscribe-mail",
            move || -> Result<SentMessage, String> {
                match oauth::load_session_secret(&send_cfg) {
                    Ok(secret) => imap_smtp::send_smtp(&send_cfg, &secret, &send_draft)
                        .map_err(|e| format!("{e:#}")),
                    Err(err) => Err(err.to_string()),
                }
            },
        );
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.sends_in_flight = app.sends_in_flight.saturating_sub(1);
                match result {
                    Ok(sent) => {
                        app.file_unsubscribe_mail(&cfg, &draft, sent);
                        app.unsubscribe_done(dialog, cx);
                    }
                    Err(err) => app.unsubscribe_failed(&dialog.list, &err, cx),
                }
                app.quit_if_idle(cx);
            });
        })
        .detach();
    }

    /// Records the sent request in Sent, here and on the server.
    fn file_unsubscribe_mail(&mut self, cfg: &AccountConfig, draft: &SendDraft, sent: SentMessage) {
        let from = draft.sender(cfg);
        let to = draft
            .to
            .iter()
            .map(|e| Address::from_email(e.clone()))
            .collect();
        let local_row_id = self.db.as_mut().and_then(|db| {
            db.record_local_sent_with_attachments(
                &cfg.id,
                from,
                to,
                &draft.subject,
                &draft.body_text,
                None,
                Some(&sent.message_id),
                Vec::new(),
            )
            .ok()
        });
        if !cfg.server_saves_sent_copy() {
            self.submit_imap(
                &cfg.id,
                ImapCommand::AppendSent {
                    raw: sent.raw,
                    local_row_id,
                },
            );
        }
    }

    /// The list has been asked: remember it for the sender, say so, and file the
    /// sender's existing mail if the person chose to.
    fn unsubscribe_done(&mut self, dialog: UnsubscribeDialog, cx: &mut Context<Self>) {
        let key = (dialog.account_id.clone(), dialog.sender.clone());
        if !self.demo_mode
            && let Some(db) = &self.db
        {
            let _ = db.mark_unsubscribed(&dialog.account_id, &dialog.sender);
        }
        self.unsubscribed.insert(key);
        self.reload_store_from_db(cx);
        self.set_status(if self.demo_mode {
            format!("Unsubscribed from {} (demo)", dialog.list)
        } else {
            format!("Unsubscribed from {}", dialog.list)
        });
        if dialog.archive_existing {
            self.archive_from_sender(&dialog.account_id, &dialog.sender, &dialog.sender_name, cx);
        }
        cx.notify();
    }

    /// Moves the Inbox conversations that are only from `sender` to Archive.
    fn archive_from_sender(
        &mut self,
        account_id: &str,
        sender: &str,
        sender_name: &str,
        cx: &mut Context<Self>,
    ) {
        let source = FolderSelection::Role(FolderRole::Inbox);
        let mut undos = Vec::new();
        let mut count = 0;
        for id in self.archivable_from(account_id, sender) {
            let before = self.begin_undoable_move(&id);
            if self.store.archive_thread(&id, &source) {
                count += 1;
                undos.extend(self.hold_move(before, &id, &source, FolderRole::Archive));
            }
        }
        if count == 0 {
            return;
        }
        let text = format!(
            "Archived {count} conversation{} from {sender_name}",
            if count == 1 { "" } else { "s" }
        );
        if undos.is_empty() {
            self.set_status(text);
        } else {
            self.set_status_undo(text, UndoAction::Many(undos));
        }
        self.ensure_valid_selection(cx);
    }

    pub(super) fn render_unsubscribe_dialog(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(d) = &self.unsubscribe_dialog else {
            return div().into_any_element();
        };
        let mobile = self.mobile_layout;
        let (what, confirm_label) = match &d.method {
            UnsubscribeMethod::OneClick { .. } => (
                format!(
                    "Filament will ask {} to remove {} from the list. Nothing else is sent.",
                    d.host, d.address
                ),
                "Unsubscribe",
            ),
            UnsubscribeMethod::Mail(target) => (
                format!(
                    "Filament will send an unsubscribe email to {} from {} ({}). \
                     It will appear in Sent.",
                    target.to, d.account_label, d.address
                ),
                "Unsubscribe",
            ),
            UnsubscribeMethod::Web { .. } => (
                format!(
                    "This opens {} in your browser, where you finish unsubscribing. \
                     Filament can't tell whether you do.",
                    d.host
                ),
                "Open browser",
            ),
        };
        let mut text = div()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .text_color(theme.ink)
                    .text_size(theme.sz(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Unsubscribe from {}?", d.list)),
            )
            .child(
                div()
                    .text_color(theme.mute)
                    .text_size(theme.sz(14.0))
                    .line_height(theme.sz(20.0))
                    .child(what),
            );
        if d.in_junk {
            text = text.child(
                div()
                    .text_color(theme.danger)
                    .text_size(theme.sz(14.0))
                    .line_height(theme.sz(20.0))
                    .child(
                        "This message is in Junk. Unsubscribing confirms to the sender that \
                         your address is read, which can bring more spam. Only go on if you \
                         signed up for this list.",
                    ),
            );
        }
        if d.archivable > 0 {
            let checked = d.archive_existing;
            let box_size = theme.sf(18.0);
            let n = d.archivable;
            let label = format!(
                "Also move {} existing conversation{} from {} to Archive",
                if n == 1 {
                    "the".to_string()
                } else {
                    n.to_string()
                },
                if n == 1 { "" } else { "s" },
                d.sender_name
            );
            text = text.child(
                div()
                    .id("unsubscribe-archive")
                    .mt(px(4.0))
                    .min_h(px(if mobile { 44.0 } else { 28.0 }))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .fl_focusable(theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(d) = &mut this.unsubscribe_dialog {
                            d.archive_existing = !d.archive_existing;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .w(px(box_size))
                            .h(px(box_size))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(if checked { theme.sig } else { theme.line2 })
                            .when(checked, |b| {
                                b.bg(theme.sig)
                                    .child(check_mark(box_size * 0.7, theme.on_sig))
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_color(theme.ink)
                            .text_size(theme.sz(14.0))
                            .line_height(theme.sz(20.0))
                            .child(label),
                    ),
            );
        }
        fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 460.0))
            .flex()
            .flex_col()
            .child(text)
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
                            "btn-unsubscribe-cancel",
                            "Cancel",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.unsubscribe_dialog = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        fl_button(
                            "btn-unsubscribe-confirm",
                            confirm_label,
                            None,
                            ButtonVariant::Primary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_unsubscribe(cx))),
                    ),
            )
            .into_any_element()
    }
}
