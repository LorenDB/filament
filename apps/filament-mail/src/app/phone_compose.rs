//! The composer on a phone: a page of its own under a top bar with Back, what is
//! being written, Send and a menu (attach, save, sending account, discard). Back
//! keeps what was written as a draft, as phone mail apps do, with Undo to carry
//! on. In a short window (a phone on its side, or the on-screen keyboard, which
//! shrinks the window on Linux phones) the envelope folds into one line while the
//! message is typed, so the message keeps the room.

use super::*;

/// Shorter than this (at 100% zoom), the page can't show the envelope, the
/// toolbar and a useful stretch of the message at once.
const SHORT_COMPOSE_HEIGHT: f32 = 560.0;

/// Which parts of the composer a phone shows above the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PhoneComposeLayout {
    /// To, Cc, Bcc and Subject, a row each; otherwise one line that opens them.
    pub envelope: bool,
    /// The From row above them (the menu changes the sender too).
    pub from: bool,
    /// The formatting toolbar.
    pub toolbar: bool,
}

impl PhoneComposeLayout {
    pub const FULL: Self = Self {
        envelope: true,
        from: true,
        toolbar: true,
    };
}

/// Where the typing goes in the composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ComposeFocus {
    Body,
    Envelope,
    Elsewhere,
}

/// The parts to show in a window `height` tall: everything when there is room;
/// in a short window, the toolbar and a summary line while the message is typed,
/// and only the fields typed in (no From, no toolbar) while an address or the
/// subject is, so the one with the caret stays in view.
pub(super) fn phone_compose_layout(
    height: f32,
    scale: f32,
    focus: ComposeFocus,
) -> PhoneComposeLayout {
    let short = height < SHORT_COMPOSE_HEIGHT * scale.clamp(0.9, 1.25);
    match (short, focus) {
        (true, ComposeFocus::Body) => PhoneComposeLayout {
            envelope: false,
            from: false,
            toolbar: true,
        },
        (true, ComposeFocus::Envelope) => PhoneComposeLayout {
            envelope: true,
            from: false,
            toolbar: false,
        },
        _ => PhoneComposeLayout::FULL,
    }
}

/// What Back does to the composer on a phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ComposeBack {
    /// Nothing would be lost: it just closes.
    Close,
    /// A reply opened from the reply box goes back there, as typed.
    ReturnToReply,
    /// It is kept as a draft, then closes.
    SaveDraft,
    /// Everything was deleted: its earlier draft goes too.
    RemoveDraft,
}

/// Back on a composer: `edited` when it differs from how it opened (or from its
/// last saved draft), `blank` when every field is empty, `has_draft` when a draft
/// of it is stored.
pub(super) fn compose_back(
    expanded_reply: bool,
    edited: bool,
    blank: bool,
    has_draft: bool,
) -> ComposeBack {
    if expanded_reply {
        ComposeBack::ReturnToReply
    } else if !edited {
        ComposeBack::Close
    } else if blank {
        if has_draft {
            ComposeBack::RemoveDraft
        } else {
            ComposeBack::Close
        }
    } else {
        ComposeBack::SaveDraft
    }
}

impl MailApp {
    pub(super) fn compose_focus(&self) -> ComposeFocus {
        match self.active_input {
            ActiveInput::ComposeBody => ComposeFocus::Body,
            input if input.is_compose() => ComposeFocus::Envelope,
            _ => ComposeFocus::Elsewhere,
        }
    }

    /// Every field of the composer is empty.
    fn compose_is_blank(&self) -> bool {
        self.compose_to.as_str().trim().is_empty()
            && self.compose_cc.as_str().trim().is_empty()
            && self.compose_bcc.as_str().trim().is_empty()
            && self.compose_subject.as_str().trim().is_empty()
            && self.compose_body.buffer.as_str().trim().is_empty()
            && self.compose_attachments.is_empty()
    }

    /// Back on a phone's composer (its arrow, Escape, Android's Back): closes it,
    /// keeping an edited message as a draft. If the draft can't be stored, the
    /// composer stays open and says so.
    pub(super) fn phone_compose_back(&mut self, cx: &mut Context<Self>) {
        if !self.compose_open {
            return;
        }
        let unsaved = self
            .compose_saved
            .is_some_and(|saved| saved != self.compose_fingerprint());
        let action = compose_back(
            self.compose_reply_thread.is_some(),
            self.compose_dirty() || unsaved,
            self.compose_is_blank(),
            self.compose_draft.is_some(),
        );
        match action {
            ComposeBack::Close => self.clear_compose(),
            ComposeBack::ReturnToReply => self.collapse_reply_composer(true, cx),
            ComposeBack::RemoveDraft => {
                // Saving an emptied message removes its draft.
                self.persist_compose_draft(true, cx);
                self.clear_compose();
                self.set_status("Empty draft discarded");
            }
            ComposeBack::SaveDraft if self.demo_mode => {
                let snapshot = self.compose_snapshot();
                self.clear_compose();
                self.set_status_undo(
                    "Sample inbox: drafts are not stored",
                    UndoAction::ReopenCompose(Box::new(snapshot)),
                );
            }
            ComposeBack::SaveDraft => {
                let earlier_error = self.error_in(ErrorScope::List).map(str::to_string);
                if self.persist_compose_draft(true, cx) {
                    // Taken after saving, so Undo carries on with the same draft.
                    let snapshot = self.compose_snapshot();
                    self.clear_compose();
                    self.set_status_undo(
                        "Draft saved",
                        UndoAction::ReopenCompose(Box::new(snapshot)),
                    );
                } else {
                    // Saving reports its failure under the list; it belongs here.
                    let error = self
                        .error_in(ErrorScope::List)
                        .filter(|text| Some(*text) != earlier_error.as_deref())
                        .map(str::to_string);
                    let reason = match error {
                        Some(text) => {
                            self.dismiss_error(ErrorScope::List, cx);
                            text
                        }
                        None => "The draft could not be saved".to_string(),
                    };
                    self.set_error_in(
                        ErrorScope::Compose,
                        format!("{reason}. Send it, or discard it from the menu."),
                    );
                }
            }
        }
        cx.notify();
    }

    /// Discard from the phone composer's menu: throws the message and its draft
    /// away, with Undo to bring the message back.
    pub(super) fn phone_discard_compose(&mut self, cx: &mut Context<Self>) {
        let blank = self.compose_is_blank();
        let mut snapshot = self.compose_snapshot();
        // Its stored draft is removed now; Undo starts a new one.
        snapshot.draft = None;
        self.drop_compose(cx);
        if blank {
            self.set_status("Discarded message");
        } else {
            self.set_status_undo(
                "Message discarded",
                UndoAction::ReopenCompose(Box::new(snapshot)),
            );
        }
        cx.notify();
    }

    /// Undo of Back or Discard: the message opens again as it was.
    pub(super) fn reopen_compose(&mut self, snapshot: ComposeSnapshot, cx: &mut Context<Self>) {
        // Whatever is being written meanwhile is kept as a draft.
        self.park_open_compose(cx);
        self.close_drawer(cx);
        self.restore_compose(snapshot);
        self.ensure_spell_checker(cx);
        cx.notify();
    }

    /// The phone composer's top bar: Back, what is being written, Send, and the menu.
    pub(super) fn render_phone_compose_bar(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let menu_open = self
            .context_menu
            .as_ref()
            .is_some_and(|m| *m.target() == ContextTarget::ComposeMenu);
        div()
            .id("mobile-top-bar-compose")
            .h(px(MOBILE_TOP_BAR_HEIGHT))
            .w_full()
            .px(px(4.0))
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(
                fl_icon_button_untipped(
                    "mobile-btn-compose-back",
                    Icon::ArrowLeft,
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .w(px(44.0))
                .h(px(44.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.phone_compose_back(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(theme.ink)
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.compose_kind.title()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        fl_button_with_icon(
                            "mobile-btn-compose-send",
                            Icon::Send,
                            "Send",
                            None,
                            ButtonVariant::Signal,
                            theme,
                        )
                        .h(px(44.0))
                        .on_click(cx.listener(|this, _, _, cx| this.send_compose(cx))),
                    )
                    .child(
                        fl_icon_button_untipped(
                            "mobile-btn-compose-more",
                            Icon::More,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .w(px(44.0))
                        .h(px(44.0))
                        .when(menu_open, |b| b.bg(theme.selected))
                        .on_click(cx.listener(
                            |this, ev: &ClickEvent, window, cx| {
                                let at = mobile::below_top_bar(window, ev.position().x);
                                this.open_context_menu(at, ContextTarget::ComposeMenu, cx);
                            },
                        )),
                    ),
            )
            .into_any_element()
    }

    /// The envelope folded into one line (who it is to, and the subject) while
    /// the message is typed in a short window. Tapping it opens the envelope.
    pub(super) fn render_envelope_summary(
        &self,
        theme: &FilamentTheme,
        gutter: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let to = recipients::summary(self.compose_to.as_str());
        let to = to.as_str();
        let subject = self.compose_subject.as_str().trim();
        let text = match (to.is_empty(), subject.is_empty()) {
            (true, true) => "No recipients yet".to_string(),
            (false, true) => to.to_string(),
            (true, false) => format!("No recipients \u{b7} {subject}"),
            (false, false) => format!("{to} \u{b7} {subject}"),
        };
        div()
            .id("compose-envelope-summary")
            .flex_shrink_0()
            .h(theme.sp(44.0))
            .px(gutter)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .border_b_1()
            .border_color(theme.line.opacity(0.45))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.active_input = ActiveInput::ComposeTo;
                cx.notify();
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.mute)
                    .text_size(theme.sz(13.0))
                    .child("To"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(if to.is_empty() && subject.is_empty() {
                        theme.mute
                    } else {
                        theme.ink
                    })
                    .text_size(theme.sz(14.0))
                    .child(text),
            )
            .child(fl_icon(Icon::ChevronDown, theme.sf(14.0), theme.mute))
            .into_any_element()
    }

    /// The minimum height of an envelope row: a full touch target on a phone.
    pub(super) fn envelope_row_h(&self, theme: &FilamentTheme) -> Pixels {
        theme.sp(if self.mobile_layout { 44.0 } else { 42.0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_closes_what_has_nothing_to_keep() {
        assert_eq!(compose_back(false, false, false, false), ComposeBack::Close);
        // Opened from Drafts and left as it was: the draft stays as it is.
        assert_eq!(compose_back(false, false, false, true), ComposeBack::Close);
        // Typed into, then emptied again.
        assert_eq!(compose_back(false, true, true, false), ComposeBack::Close);
    }

    #[test]
    fn back_keeps_an_edited_message_as_a_draft() {
        assert_eq!(
            compose_back(false, true, false, false),
            ComposeBack::SaveDraft
        );
        assert_eq!(
            compose_back(false, true, false, true),
            ComposeBack::SaveDraft
        );
        // A stored draft that was emptied is removed rather than kept blank.
        assert_eq!(
            compose_back(false, true, true, true),
            ComposeBack::RemoveDraft
        );
    }

    #[test]
    fn back_returns_an_expanded_reply_to_its_box() {
        for (edited, blank, has_draft) in [
            (false, false, false),
            (true, false, true),
            (true, true, false),
        ] {
            assert_eq!(
                compose_back(true, edited, blank, has_draft),
                ComposeBack::ReturnToReply
            );
        }
    }

    #[test]
    fn a_tall_window_shows_the_whole_composer() {
        for focus in [
            ComposeFocus::Body,
            ComposeFocus::Envelope,
            ComposeFocus::Elsewhere,
        ] {
            assert_eq!(
                phone_compose_layout(850.0, 1.0, focus),
                PhoneComposeLayout::FULL
            );
        }
    }

    #[test]
    fn a_short_window_keeps_room_for_what_is_typed() {
        // A phone on its side, or with the on-screen keyboard up.
        let body = phone_compose_layout(400.0, 1.0, ComposeFocus::Body);
        assert!(!body.envelope && body.toolbar);
        let envelope = phone_compose_layout(400.0, 1.0, ComposeFocus::Envelope);
        assert!(envelope.envelope && !envelope.from && !envelope.toolbar);
        assert_eq!(
            phone_compose_layout(400.0, 1.0, ComposeFocus::Elsewhere),
            PhoneComposeLayout::FULL
        );
        // Zooming in needs more height for the same rows.
        assert_eq!(
            phone_compose_layout(600.0, 1.0, ComposeFocus::Body),
            PhoneComposeLayout::FULL
        );
        assert!(!phone_compose_layout(600.0, 1.25, ComposeFocus::Body).envelope);
    }
}
