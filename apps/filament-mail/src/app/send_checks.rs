//! The question Send asks when a message looks unfinished: it mentions an
//! attachment that is not there, or it has no subject. The checks themselves
//! are `mail_core::compose_checks`; this is the dialog and what its buttons do.
//!
//! Enter takes the suggested fix (attach a file, or add a subject), Ctrl+Enter
//! sends anyway, Escape goes back to the message.

use super::*;
use mail_core::compose_checks::{SendReminders, send_reminders};

/// Which message the question is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SendCheckTarget {
    /// The full composer, on the desktop or the phone.
    Compose,
    /// The reply box under a conversation.
    QuickReply,
}

/// Send was pressed and is waiting for an answer.
#[derive(Clone, Copy, Debug)]
pub(super) struct SendCheck {
    target: SendCheckTarget,
    reminders: SendReminders,
    /// Send later's time, for "Send anyway".
    send_at: Option<i64>,
}

impl MailApp {
    /// Sends the composer's message, after asking about anything that looks
    /// forgotten.
    pub(super) fn send_compose(&mut self, cx: &mut Context<Self>) {
        self.send_compose_with(false, cx);
    }

    /// Sends the reply typed under the conversation, after asking about a
    /// forgotten attachment.
    pub(super) fn send_quick_reply(&mut self, cx: &mut Context<Self>) {
        self.send_quick_reply_with(false, cx);
    }

    /// Whether Send should stop and ask: opens the question when `text` (what
    /// the person wrote, quotes included) needs one.
    pub(super) fn ask_before_sending(
        &mut self,
        target: SendCheckTarget,
        text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let (subject, has_attachments) = match target {
            SendCheckTarget::Compose => (
                Some(self.compose_subject.as_str()),
                !self.compose_attachments.is_empty(),
            ),
            SendCheckTarget::QuickReply => (None, !self.quick_reply_attachments.is_empty()),
        };
        let reminders = send_reminders(text, subject, has_attachments, self.config.remind_attachments);
        if !reminders.any() {
            return false;
        }
        self.send_check = Some(SendCheck {
            target,
            reminders,
            send_at: self.outbox.schedule.take(),
        });
        cx.notify();
        true
    }

    /// "Send anyway".
    pub(super) fn send_checked_anyway(&mut self, cx: &mut Context<Self>) {
        let Some(check) = self.send_check.take() else {
            return;
        };
        self.outbox.schedule = check.send_at;
        match check.target {
            SendCheckTarget::Compose => self.send_compose_with(true, cx),
            SendCheckTarget::QuickReply => self.send_quick_reply_with(true, cx),
        }
        self.outbox.schedule = None;
        cx.notify();
    }

    /// "Attach file…": back to the message with the file picker open.
    pub(super) fn send_check_attach(&mut self, cx: &mut Context<Self>) {
        let Some(check) = self.send_check.take() else {
            return;
        };
        match check.target {
            SendCheckTarget::Compose => self.pick_compose_attachments(cx),
            SendCheckTarget::QuickReply => self.pick_quick_reply_attachments(cx),
        }
        cx.notify();
    }

    /// "Add subject": back to the message with the subject field focused.
    pub(super) fn send_check_add_subject(&mut self, cx: &mut Context<Self>) {
        self.send_check = None;
        self.active_input = ActiveInput::ComposeSubject;
        cx.notify();
    }

    /// The fix the question suggests, for Enter and the primary button.
    fn send_check_primary(&mut self, cx: &mut Context<Self>) {
        match self.send_check.map(|c| c.reminders) {
            Some(r) if r.attachment => self.send_check_attach(cx),
            Some(_) => self.send_check_add_subject(cx),
            None => {}
        }
    }

    /// Keys while the question is open: it takes all of them.
    pub(super) fn send_check_key(&mut self, key: &str, ctrl_or_cmd: bool, cx: &mut Context<Self>) {
        match key {
            "enter" if ctrl_or_cmd => self.send_checked_anyway(cx),
            "enter" => self.send_check_primary(cx),
            "escape" => {
                self.send_check = None;
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn render_send_check(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reminders = self.send_check.map(|c| c.reminders).unwrap_or_default();
        let (title, detail) = match (reminders.attachment, reminders.subject) {
            (true, true) => (
                "Send this message as it is?",
                "It looks like you meant to attach a file, and it has no subject.",
            ),
            (true, false) => (
                "It looks like you meant to attach a file",
                "The message mentions an attachment, but nothing is attached.",
            ),
            _ => (
                "Send without a subject?",
                "Messages with a subject are easier for people to find and recognize later.",
            ),
        };
        let mut buttons = div()
            .px(px(20.0))
            .pt(px(4.0))
            .pb(px(16.0))
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .gap(px(8.0))
            .child(
                fl_button(
                    "btn-send-check-anyway",
                    "Send anyway",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.send_checked_anyway(cx))),
            );
        if reminders.subject {
            buttons = buttons.child(
                fl_button(
                    "btn-send-check-subject",
                    "Add subject",
                    None,
                    if reminders.attachment {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Primary
                    },
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.send_check_add_subject(cx))),
            );
        }
        if reminders.attachment {
            buttons = buttons.child(
                fl_button(
                    "btn-send-check-attach",
                    "Attach file\u{2026}",
                    None,
                    ButtonVariant::Primary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.send_check_attach(cx))),
            );
        }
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
                            .child(title),
                    )
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(14.0))
                            .line_height(theme.sz(20.0))
                            .child(detail),
                    ),
            )
            .child(buttons)
            .into_any_element()
    }
}
