//! Snoozing conversations (`mail_core::snooze`): out of the Inbox until a time,
//! then back at its top, unread, with a notification.
//!
//! Snooze is kept on this computer; the server's Inbox keeps the conversation, so
//! other mail apps still show it there. How the rest of the app treats a snoozed
//! conversation:
//! - the Inbox list, its unread count, the window title, the tray and taskbar
//!   badge leave it out (`MailStore::shows_in`); the Snoozed view lists it with
//!   the time it comes back;
//! - searching the Inbox leaves it out like the list, searching the Snoozed view or
//!   All mail finds it;
//! - snoozing withdraws its new-mail notification;
//! - new mail in it brings it back at once, and that mail is announced as usual;
//! - archiving, deleting, moving or swiping it away from the Snoozed view forgets
//!   the snooze (seen at the next look, which a sync or the timer brings);
//! - waking marks it unread the way Mark unread does (queued for the server like
//!   any flag change, so a sync in between doesn't undo it).

use super::later::now_epoch;
use super::*;
use crate::new_mail::NewMail;
use mail_core::snooze::{self, SnoozeChange};

impl MailApp {
    /// Whether all of `ids` can be snoozed: they are in the Inbox (or snoozed).
    pub(super) fn can_snooze(&self, ids: &[String]) -> bool {
        !ids.is_empty()
            && ids.iter().all(|id| {
                self.store
                    .threads
                    .iter()
                    .find(|t| t.id == *id)
                    .is_some_and(|t| t.in_folder(FolderRole::Inbox))
            })
    }

    /// Snoozes `ids` until `at`; the open one makes way for the next, as Archive does.
    pub(super) fn snooze_and_advance(&mut self, ids: Vec<String>, at: i64, cx: &mut Context<Self>) {
        let open = self
            .selected_thread_id
            .as_ref()
            .is_some_and(|id| ids.contains(id));
        let in_selection =
            self.selection_mode_on() && ids.iter().all(|id| self.multi_selected.contains(id));
        if open && !in_selection {
            self.act_and_advance(cx, move |this, cx| this.snooze_threads(&ids, at, cx));
        } else {
            self.snooze_threads(&ids, at, cx);
        }
        if in_selection {
            self.end_selection(cx);
        }
    }

    fn snooze_threads(&mut self, ids: &[String], at: i64, cx: &mut Context<Self>) {
        if !self.can_snooze(ids) {
            self.set_status("Only conversations in the Inbox can be snoozed");
            cx.notify();
            return;
        }
        let now = now_epoch();
        let mut before = Vec::new();
        let mut failed = None;
        for id in ids {
            let Some(thread) = self.store.threads.iter().find(|t| t.id == *id) else {
                continue;
            };
            let Some(db) = self.local_db() else {
                failed = Some("the mail cache is not available".to_string());
                break;
            };
            if let Err(err) = db.snooze(thread, at, now) {
                failed = Some(format!("{err:#}"));
                break;
            }
            before.push((id.clone(), self.store.snoozed.get(id).copied()));
        }
        self.load_snoozes();
        if let Some(err) = failed {
            self.set_error(format!("Couldn't snooze: {err}"));
        } else if !before.is_empty() {
            let when = self.time_ctx().later_phrase(at);
            let what = match before.len() {
                1 => "Snoozed".to_string(),
                n => format!("Snoozed {n} conversations"),
            };
            self.set_status_undo(
                format!("{what} until {when} · kept on this computer"),
                UndoAction::Snooze(before),
            );
        }
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    pub(super) fn unsnooze_threads(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let mut before = Vec::new();
        for id in ids {
            let Some(&at) = self.store.snoozed.get(id) else {
                continue;
            };
            if self
                .local_db()
                .is_some_and(|db| db.unsnooze(id).unwrap_or(false))
            {
                before.push((id.clone(), Some(at)));
            }
        }
        self.load_snoozes();
        if !before.is_empty() {
            self.set_status_undo("Back in the Inbox", UndoAction::Snooze(before));
        }
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    /// Undo: each conversation back to how it was (snoozed until a time, or not).
    pub(super) fn restore_snoozes(
        &mut self,
        before: Vec<(String, Option<i64>)>,
        cx: &mut Context<Self>,
    ) {
        let now = now_epoch();
        for (id, at) in before {
            let Some(db) = self.local_db() else { break };
            match at {
                Some(at) => {
                    if let Some(thread) = self.store.threads.iter().find(|t| t.id == id) {
                        let _ = db.snooze(thread, at, now);
                    }
                }
                None => {
                    let _ = db.unsnooze(&id);
                }
            }
        }
        self.load_snoozes();
        self.set_status("Undone");
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    /// Takes the cache's snoozes into the store.
    fn load_snoozes(&mut self) {
        let entries = self
            .local_db()
            .and_then(|db| db.snoozes().ok())
            .unwrap_or_default();
        self.store.set_snoozes(&entries);
    }

    /// Looks at every snoozed conversation: wakes those whose time has come,
    /// brings back those with new mail, and forgets those that left the Inbox.
    /// Runs after each reload from the cache and on the timer.
    pub(super) fn review_snoozes(&mut self, cx: &mut Context<Self>) {
        let now = now_epoch();
        let Some((changes, entries)) = self.local_db().and_then(|db| {
            let entries = db.snoozes().ok()?;
            let changes = snooze::review(&entries, &self.store.threads, now);
            if changes.is_empty() {
                return Some((changes, entries));
            }
            db.apply_snooze_changes(&changes, now).ok()?;
            Some((changes, db.snoozes().ok()?))
        }) else {
            return;
        };
        let was_empty = self.store.snoozed.is_empty() && self.store.woken.is_empty();
        if !(was_empty && entries.is_empty()) {
            self.store.set_snoozes(&entries);
        }
        if changes.is_empty() {
            return;
        }
        let back: Vec<NewMail> = changes
            .iter()
            .filter_map(|change| match change {
                SnoozeChange::Wake(id) => self.store.threads.iter().find(|t| t.id == *id),
                _ => None,
            })
            .map(|thread| NewMail {
                thread_id: thread.id.clone(),
                message_id: thread
                    .messages
                    .last()
                    .map(|m| m.id.clone())
                    .unwrap_or_default(),
                from: "Snoozed conversation is back".to_string(),
                subject: thread.subject.clone(),
                snippet: thread.snippet.clone(),
                sort_epoch: now,
            })
            .collect();
        for (id, flagged) in self.store.wake_snoozed(&changes) {
            if !self.demo_mode {
                self.persist_and_push_flags(&id, true, flagged, cx);
            }
        }
        if !back.is_empty() {
            crate::desktop::notify_new_mail(cx, &back, self.window_focused);
            let subject = |m: &NewMail| {
                let s = m.subject.trim();
                if s.is_empty() {
                    "(no subject)".to_string()
                } else {
                    s.to_string()
                }
            };
            self.set_status(match back.as_slice() {
                [one] => format!("Snoozed conversation is back: {}", subject(one)),
                many => format!("{} snoozed conversations are back in the Inbox", many.len()),
            });
        }
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    /// The time column of a row in the Snoozed view: when it comes back.
    pub(super) fn snooze_row_time(
        &self,
        thread: &mail_core::Thread,
        times: &times::TimeCtx,
    ) -> Option<String> {
        if self.folder_selection != FolderSelection::Role(FolderRole::Snoozed) {
            return None;
        }
        self.store
            .snoozed
            .get(&thread.id)
            .map(|&at| times.later(at))
    }

    /// The reader's Snooze button, for a conversation in the Inbox.
    pub(super) fn render_snooze_button(
        &self,
        thread_id: &str,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ids = vec![thread_id.to_string()];
        if !self.can_snooze(&ids) {
            return None;
        }
        let until = self.store.snoozed.get(thread_id).copied();
        let open = self
            .context_menu
            .as_ref()
            .is_some_and(|m| matches!(m.target(), ContextTarget::Snooze(_)));
        let tip = match until {
            Some(at) => format!(
                "Snoozed until {} · change it or unsnooze",
                self.time_ctx().later_phrase(at)
            ),
            None => "Snooze · kept on this computer, not on the server".to_string(),
        };
        let button = self.later.snooze_button.clone();
        Some(
            fl_icon_button_untipped(
                "act-snooze",
                Icon::Clock,
                ButtonVariant::Ghost,
                until.map(|_| theme.sig),
                theme,
            )
            .when(open, |b| b.bg(theme.selected))
            .when(!open, |b| {
                b.tooltip(fl_tooltip(tip, self.hint(Command::Snooze), theme))
            })
            .child(
                canvas(
                    move |bounds, _, _| button.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                let at = match this.later.snooze_button.get() {
                    Some(b) => point(b.left(), b.bottom() + px(4.0)),
                    None => ev.position(),
                };
                this.open_context_menu(at, ContextTarget::Snooze(ids.clone()), cx);
                if ev.is_keyboard()
                    && let Some(menu) = this.context_menu.as_mut()
                {
                    menu.highlight_first();
                }
            }))
            .into_any_element(),
        )
    }

    /// The sample inbox starts with one conversation snoozed until tomorrow.
    pub(super) fn seed_demo_snooze(&mut self) {
        let Some(thread) = self
            .store
            .threads
            .iter()
            .filter(|t| t.in_folder(FolderRole::Inbox))
            .nth(3)
            .cloned()
        else {
            return;
        };
        let Some(at) = mail_core::later::LaterChoice::TomorrowMorning
            .at(&jiff::Zoned::now())
            .map(|z| z.timestamp().as_second())
        else {
            return;
        };
        if let Some(db) = self.local_db() {
            let _ = db.snooze(&thread, at, now_epoch());
        }
    }
}
