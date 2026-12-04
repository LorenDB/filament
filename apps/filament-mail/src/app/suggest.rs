//! Completing recipients in the composer from people already in the cache, and
//! forgetting an address so it is not suggested again.

use super::*;
use gpui::{HighlightStyle, StyledText};
use mail_core::Thread;
use mail_core::contacts::{self, Contact, ForgottenAddresses};

/// Suggestions shown under a recipient field.
const SHOWN: usize = 5;

/// What the contact list is gathered from: conversations, messages, and the newest
/// message's date. Mail arriving, a message sent or a sync changes it.
fn contacts_source(threads: &[Thread]) -> (usize, usize, i64) {
    let mut messages = 0;
    let mut newest = i64::MIN;
    for thread in threads {
        messages += thread.messages.len();
        for msg in &thread.messages {
            newest = newest.max(msg.sort_epoch);
        }
    }
    (threads.len(), messages, newest)
}

impl MailApp {
    pub(super) fn contacts(&self) -> Arc<Vec<Contact>> {
        let source = contacts_source(&self.store.threads);
        if self.recipients.contacts_from.get() == source
            && let Some(cached) = self.contacts_cache.borrow().as_ref()
        {
            return cached.clone();
        }
        // Every address of every account, aliases too, is left out.
        let mut mine: Vec<String> = Vec::new();
        for acc in &self.store.accounts {
            mine.extend(self.store.self_emails(&acc.id));
        }
        let mut all = contacts::collect_contacts(&self.store.threads, &mine);
        self.with_forgotten(|forgotten| all.retain(|c| !forgotten.contains(&c.email)));
        let built = Arc::new(all);
        *self.contacts_cache.borrow_mut() = Some(built.clone());
        self.recipients.contacts_from.set(source);
        built
    }

    /// The forgotten addresses, read from disk the first time (never in the sample
    /// inbox, which keeps them for the session only).
    fn with_forgotten<R>(&self, f: impl FnOnce(&mut ForgottenAddresses) -> R) -> R {
        let demo = self.demo_mode;
        let mut slot = self.recipients.forgotten.borrow_mut();
        let list = slot.get_or_insert_with(|| {
            if demo {
                ForgottenAddresses::default()
            } else {
                ForgottenAddresses::load()
            }
        });
        f(list)
    }

    /// Stops (or, with `forgotten` false, starts again) suggesting `email`.
    pub(super) fn set_address_forgotten(&mut self, email: &str, forgotten: bool) {
        let demo = self.demo_mode;
        let saved = self.with_forgotten(|list| {
            let changed = if forgotten {
                list.forget(email)
            } else {
                list.remember(email)
            };
            if changed && !demo {
                list.save()
            } else {
                Ok(())
            }
        });
        if let Err(err) = saved {
            self.set_error(format!("Could not save the forgotten addresses: {err:#}"));
        }
        self.contacts_cache.borrow_mut().take();
    }

    /// "Forget" on suggestion `index`, or Shift+Delete on the highlighted one: it is
    /// not suggested again. Its mail stays as it is.
    fn forget_suggestion(&mut self, input: ActiveInput, index: usize, cx: &mut Context<Self>) {
        let picks = self.recipient_suggestions(input);
        let Some(pick) = picks.get(index) else {
            return;
        };
        let email = pick.email.clone();
        let who = pick.name.clone().unwrap_or_else(|| email.clone());
        self.set_address_forgotten(&email, true);
        self.suggest_index = self.suggest_index.min(picks.len().saturating_sub(2));
        self.set_status_undo(
            format!("{who} won\u{2019}t be suggested again"),
            UndoAction::ForgetAddress(email),
        );
        cx.notify();
    }

    /// What has been typed after the chips in the focused recipient field, when its
    /// caret is there.
    fn typed_recipient(&self, input: ActiveInput) -> Option<&str> {
        if self.suggest_hidden || self.active_input != input || !recipients::is_recipient(input) {
            return None;
        }
        let buffer = self.buffer_for(input)?;
        let text = buffer.as_str();
        let start = recipients::split(text).tail_start;
        let typed = text[start..].trim();
        (buffer.cursor() >= start && !typed.is_empty() && !typed.contains('<')).then_some(typed)
    }

    /// Suggestions for the focused recipient field (none when another field has focus).
    pub(super) fn recipient_suggestions(&self, input: ActiveInput) -> Vec<Contact> {
        let Some(typed) = self.typed_recipient(input) else {
            return Vec::new();
        };
        let already: Vec<String> = [&self.compose_to, &self.compose_cc, &self.compose_bcc]
            .iter()
            .flat_map(|b| mail_core::drafts::parse_address_list(b.as_str()))
            .map(|a| a.email)
            .collect();
        let all = self.contacts();
        contacts::suggest(&all, typed, &already, SHOWN)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Puts the highlighted suggestion in place of what was typed, as a chip.
    fn accept_suggestion(&mut self, input: ActiveInput, index: usize, cx: &mut Context<Self>) {
        let picks = self.recipient_suggestions(input);
        let Some(pick) = picks.get(index.min(picks.len().saturating_sub(1))) else {
            return;
        };
        let Some(buffer) = self.buffer_for_mut(input) else {
            return;
        };
        let start = recipients::split(buffer.as_str()).tail_start;
        let mut text = buffer.as_str()[..start].trim_end().to_string();
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&pick.as_recipient());
        text.push_str(", ");
        buffer.replace_text(text);
        self.suggest_index = 0;
        self.after_input_edit(input, cx);
    }

    /// Keys for the suggestion list: Down and Up move, Enter and Tab accept,
    /// Shift+Delete forgets the highlighted address, Esc puts the list away.
    /// Returns whether the key was used.
    pub(super) fn handle_suggestion_key(
        &mut self,
        key: &str,
        ks: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let input = self.active_input;
        let count = self.recipient_suggestions(input).len();
        if count == 0 {
            return false;
        }
        let plain = !ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt;
        match key {
            "down" => self.suggest_index = (self.suggest_index + 1) % count,
            "up" => self.suggest_index = (self.suggest_index + count - 1) % count,
            "enter" | "tab" if plain && !ks.modifiers.shift => {
                self.accept_suggestion(input, self.suggest_index, cx);
            }
            "delete" if plain && ks.modifiers.shift => {
                self.forget_suggestion(input, self.suggest_index.min(count - 1), cx);
            }
            "escape" => self.suggest_hidden = true,
            _ => return false,
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(super) fn render_suggestions(
        &self,
        input: ActiveInput,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picks = self.recipient_suggestions(input);
        if picks.is_empty() {
            return None;
        }
        let typed = self.typed_recipient(input).unwrap_or("").to_string();
        let selected = self.suggest_index.min(picks.len() - 1);
        let strong = HighlightStyle {
            color: Some(theme.ink),
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let marked = |text: &str, hit: Option<std::ops::Range<usize>>| {
            StyledText::new(text.to_string()).with_highlights(hit.map(|r| (r, strong)))
        };
        let avatar = theme.sf(if theme.touch { 28.0 } else { 24.0 });
        let mut list = div()
            .id(SharedString::from(format!("suggest-{input:?}")))
            .border_1()
            .border_color(theme.line2)
            .bg(theme.surf2)
            .flex()
            .flex_col();
        for (i, pick) in picks.iter().enumerate() {
            let (in_name, in_email) = contacts::matched_ranges(pick, &typed);
            let (label, detail) = match pick.name.as_deref() {
                Some(name) => (marked(name, in_name), Some(marked(&pick.email, in_email))),
                None => (marked(&pick.email, in_email), None),
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("suggest-{input:?}-{i}")))
                    // A row a finger can pick on a phone.
                    .min_h(theme.target(36.0))
                    .pl(px(10.0))
                    .pr(px(4.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .bg(if i == selected {
                        theme.selected
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(theme.hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.accept_suggestion(input, i, cx);
                        }),
                    )
                    .child(Avatar::of(&pick.address(), theme).render(avatar, 11.0, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .py(px(4.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(theme.ink)
                                    .text_size(theme.sz(13.0))
                                    .child(label),
                            )
                            .children(detail.map(|d| {
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(theme.mute)
                                    .text_size(theme.sz(12.0))
                                    .child(d)
                            })),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("suggest-forget-{input:?}-{i}")))
                            .flex_shrink_0()
                            .h(theme.target(26.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .text_color(theme.mute)
                            .text_size(theme.sz(12.0))
                            .hover(|s| s.bg(theme.pressed).text_color(theme.ink))
                            .tooltip(fl_tooltip(
                                "Don\u{2019}t suggest this address again",
                                (!theme.touch).then(|| SharedString::from("Shift+Delete")),
                                theme,
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.forget_suggestion(input, i, cx);
                                }),
                            )
                            .child("Forget"),
                    ),
            );
        }
        Some(list.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::contacts_source;
    use mail_core::{Message, Thread};

    #[test]
    fn new_mail_or_a_sent_message_changes_the_source() {
        let msg = |epoch| Message {
            sort_epoch: epoch,
            ..Default::default()
        };
        let mut threads = vec![Thread {
            messages: vec![msg(10)],
            ..Default::default()
        }];
        let before = contacts_source(&threads);
        threads[0].messages.push(msg(5));
        let more = contacts_source(&threads);
        assert_ne!(before, more);
        threads.push(Thread::default());
        assert_ne!(more, contacts_source(&threads));
        assert_eq!(contacts_source(&threads), contacts_source(&threads));
    }
}
