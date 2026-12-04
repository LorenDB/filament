//! Replying to and forwarding the message whose menu was used.
//!
//! The reader's Reply, Reply all and Forward buttons and the keyboard answer the
//! conversation's newest message (`reader_cursor`, which only follows the
//! next/previous-message keys and survives scrolling and switching conversations,
//! is not used: it can name a message the person is no longer looking at). A
//! message's own menu answers that message; for the newest one that is the same as
//! the buttons.

use super::*;
use super::context_menu::ContextAction;
use mail_core::ReplyFields;
use mail_core::identity::reply_message;

impl MailApp {
    /// `message_id` unless it is the open conversation's newest message, which the
    /// conversation-level actions already answer.
    fn answered_message(&self, message_id: &str) -> Option<String> {
        let thread = &self.store.threads[self.selected_thread_index()?];
        match thread.messages.last() {
            Some(last) if last.id == message_id => None,
            _ => Some(message_id.to_string()),
        }
    }

    /// Reply, Reply all or Forward from the menu of the message `message_id`.
    pub(super) fn run_message_reply_action(
        &mut self,
        action: ContextAction,
        message_id: &str,
        cx: &mut Context<Self>,
    ) {
        let chosen = self.answered_message(message_id);
        match action {
            ContextAction::Reply => {
                let Some(idx) = self.selected_thread_index() else {
                    return;
                };
                let thread = &self.store.threads[idx];
                let self_emails = self.store.self_emails(&thread.account_id);
                // The reply box under the reader answers one message; any other
                // opens a full composer.
                match chosen {
                    Some(id) if !thread.replies_answer(&id, &self_emails) => {
                        self.open_reply_to_message(Some(id), false, cx)
                    }
                    _ => self.focus_quick_reply(cx),
                }
            }
            ContextAction::ReplyAll => self.open_reply_to_message(chosen, true, cx),
            ContextAction::Forward => self.open_forward_message(chosen, cx),
            _ => {}
        }
    }

    /// Opens the composer as a reply to `message_id` (else the conversation's usual
    /// message to answer), to one person or (`all`) to everyone on it.
    pub(super) fn open_reply_to_message(
        &mut self,
        message_id: Option<String>,
        all: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.selected_thread_index() else {
            return;
        };
        let t = &self.store.threads[idx];
        let self_emails = self.store.self_emails(&t.account_id);
        let chosen = message_id
            .as_deref()
            .and_then(|id| t.messages.iter().find(|m| m.id == id));
        // Sent from the address the answered message went to.
        let answered = chosen.or_else(|| reply_message(t, &self_emails));
        let from = self.reply_from(&t.account_id, answered);
        let fields = match chosen {
            Some(msg) => msg.reply_fields(&self_emails, all),
            None => {
                let (in_reply_to, references) = t.reply_headers();
                ReplyFields {
                    to: t.reply_target(&self_emails),
                    cc: if all { t.reply_all_recipients(&self_emails) } else { Vec::new() },
                    in_reply_to,
                    references,
                    quote: t.reply_quote(&self_emails).unwrap_or_default(),
                }
            }
        };
        let to_addr = fields.to.map(|a| a.email).unwrap_or_default();
        let cc_list: Vec<String> = fields.cc.into_iter().map(|a| a.email).collect();
        let subj = if t.subject.to_ascii_lowercase().starts_with("re:") {
            t.subject.clone()
        } else {
            format!("Re: {}", t.subject)
        };
        let account_id = t.account_id.clone();

        self.park_open_compose(cx);
        self.palette_open = false;
        self.add_account_open = false;
        self.about_open = false;
        self.close_settings();
        self.compose_open = true;
        self.ensure_spell_checker(cx);
        self.compose_kind = if all { ComposeKind::ReplyAll } else { ComposeKind::Reply };
        self.compose_account_id = account_id;
        self.compose_to.set_text(to_addr);
        self.compose_cc.set_text(cc_list.join(", "));
        self.compose_show_cc = !self.compose_cc.is_empty();
        self.compose_bcc.clear();
        self.compose_show_bcc = false;
        self.compose_subject.set_text(subj);
        // Reply above the signature, with the message it answers quoted below.
        let mut body = String::from("\n\n");
        if let Some(sig) = self.signature_block(&self.compose_account_id, &from) {
            body.push_str(&sig);
            body.push_str("\n\n");
        }
        body.push_str(&fields.quote);
        self.begin_compose_sender(from, Some(format!("\n\n{}", fields.quote)));
        self.compose_body.set_text(body);
        self.compose_attachments.clear();
        self.compose_in_reply_to = fields.in_reply_to;
        self.compose_references = fields.references;
        self.mark_compose_baseline();
        self.active_input = ActiveInput::ComposeBody;
        cx.notify();
    }

    /// Opens the composer to forward `message_id` (else the conversation's newest
    /// message) with its text and attachments.
    pub(super) fn open_forward_message(&mut self, message_id: Option<String>, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_thread_index() else {
            return;
        };
        let t = &self.store.threads[idx];
        let subj = if t.subject.to_ascii_lowercase().starts_with("fwd:") {
            t.subject.clone()
        } else {
            format!("Fwd: {}", t.subject)
        };
        let msg = match message_id.as_deref() {
            Some(id) => t.messages.iter().find(|m| m.id == id),
            None => t.messages.last(),
        };
        let (quoted, forward_attachments) = match msg {
            Some(msg) => {
                let original = if msg.subject.trim().is_empty() { &t.subject } else { &msg.subject };
                (msg.forwarded_text(original), self.materialize_message_attachments(msg))
            }
            None => (String::from("\n\n---------- Forwarded message ----------\n"), Vec::new()),
        };
        let from = self.reply_from(&t.account_id, msg);
        let account_id = t.account_id.clone();
        self.open_forward_draft(account_id, from, subj, quoted, forward_attachments, cx);
    }
}
