//! Using Mail from the keyboard alone: Undo, Move to, Report spam, and moving
//! through the open conversation (paging, jumping to the ends, stepping from one
//! message to the next). The keys are in `shortcuts.rs`.

use super::*;
use super::moving::MoveTarget;
use mail_core::MailboxInfo;

/// A header this close to the top of the reader counts as the one being read.
const MESSAGE_SLACK: f32 = 16.0;

/// Where the reader's scroll offset goes after a page down or up. `offset_y` is 0 at
/// the top and negative once scrolled; `max_scroll` is how far the content can scroll.
/// A page is the viewport less a little overlap, so the last lines stay in view.
pub(super) fn page_scroll_offset(offset_y: f32, viewport_h: f32, max_scroll: f32, down: bool) -> f32 {
    let overlap = (viewport_h * 0.1).clamp(24.0, 56.0).min(viewport_h / 2.0);
    let step = (viewport_h - overlap).max(1.0);
    let target = if down { offset_y - step } else { offset_y + step };
    target.clamp(-max_scroll.max(0.0), 0.0)
}

/// The reader shows the end of the conversation (or all of it).
pub(super) fn scrolled_to_bottom(offset_y: f32, max_scroll: f32) -> bool {
    max_scroll <= 1.0 || offset_y <= -max_scroll + 1.0
}

/// Which message to scroll to from here. `tops` are the messages' header tops
/// measured from the top of the reader's viewport (negative: above it). `cursor` is the
/// message the last step went to: when the end of the conversation stops that header
/// from reaching the top, stepping on still moves past it instead of sticking.
pub(super) fn message_to_jump_to(
    tops: &[f32],
    cursor: Option<usize>,
    viewport_h: f32,
    forward: bool,
) -> Option<usize> {
    if forward {
        let cursor = cursor.filter(|&c| tops.get(c).is_some_and(|&t| t > -MESSAGE_SLACK && t < viewport_h));
        tops.iter()
            .enumerate()
            .position(|(i, &t)| t > MESSAGE_SLACK && cursor.is_none_or(|c| i > c))
    } else {
        tops.iter().rposition(|&t| t < -MESSAGE_SLACK)
    }
}

/// The accounts among `accounts` that have no Junk folder in `mailboxes`.
pub(super) fn accounts_without_junk(mailboxes: &[MailboxInfo], accounts: &[&str]) -> Vec<String> {
    let mut missing: Vec<String> = Vec::new();
    for &account in accounts {
        let has_junk = mailboxes
            .iter()
            .any(|m| m.account_id == account && m.role == Some(FolderRole::Junk));
        if !has_junk && !missing.iter().any(|m| m == account) {
            missing.push(account.to_string());
        }
    }
    missing
}

impl MailApp {
    /// Runs the commands of this file.
    pub(super) fn run_keyboard_command(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Undo => self.undo_latest(cx),
            Command::MoveTo => {
                let ids = self.bulk_ids();
                self.open_move_dialog(ids, cx);
            }
            Command::ReportSpam => self.act_and_advance(cx, |this, cx| {
                let ids = this.bulk_ids();
                this.report_spam(ids, cx);
            }),
            Command::ScrollPageDown => self.scroll_reader(cx, |y, h, max| page_scroll_offset(y, h, max, true)),
            Command::ScrollPageUp => self.scroll_reader(cx, |y, h, max| page_scroll_offset(y, h, max, false)),
            Command::ScrollTop => self.scroll_reader(cx, |_, _, _| 0.0),
            Command::ScrollBottom => self.scroll_reader(cx, |_, _, max| -max),
            Command::ReadNext => self.read_next(cx),
            Command::NextMessage => self.step_message(true, cx),
            Command::PreviousMessage => self.step_message(false, cx),
            _ => {}
        }
    }

    /// Runs the Undo of the newest toast that has one.
    fn undo_latest(&mut self, cx: &mut Context<Self>) {
        let newest = self.toasts.iter().rev().find(|t| t.undo.is_some()).map(|t| t.id);
        match newest {
            Some(id) => self.undo_toast(id, cx),
            None => {
                self.set_status("Nothing to undo");
                cx.notify();
            }
        }
    }

    // ---- spam ----------------------------------------------------------------------

    /// The open folder is a Junk folder, where the spam action turns into "Not spam".
    pub(super) fn in_junk_folder(&self) -> bool {
        self.folder_selection == FolderSelection::Role(FolderRole::Junk)
    }

    /// What the spam action is called here.
    pub(super) fn report_spam_label(&self) -> &'static str {
        if self.in_junk_folder() { "Not spam" } else { "Report spam" }
    }

    /// Moves conversations to their account's Junk folder, or, from a Junk folder, back
    /// to the Inbox. An account with no Junk folder is said so, not silently skipped.
    pub(super) fn report_spam(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        if self.in_junk_folder() {
            self.move_threads(ids, MoveTarget::Role(FolderRole::Inbox), cx);
            return;
        }
        if !self.demo_mode {
            let account_of = |id: &String| {
                self.store
                    .threads
                    .iter()
                    .find(|t| t.id == *id)
                    .map(|t| t.account_id.clone())
            };
            let accounts: Vec<String> = ids.iter().filter_map(account_of).collect();
            let accounts: Vec<&str> = accounts.iter().map(String::as_str).collect();
            let lacking = accounts_without_junk(&self.store.mailboxes, &accounts);
            if !lacking.is_empty() {
                let names = lacking
                    .iter()
                    .map(|a| {
                        self.store
                            .account_by_id(a)
                            .map(|acc| acc.email.clone())
                            .unwrap_or_else(|| a.clone())
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let movable: Vec<String> = ids
                    .iter()
                    .filter(|id| account_of(id).is_some_and(|a| !lacking.contains(&a)))
                    .cloned()
                    .collect();
                if movable.is_empty() {
                    self.set_status(format!("No Junk folder on {names}: nothing was moved"));
                } else {
                    self.move_threads(movable, MoveTarget::Role(FolderRole::Junk), cx);
                    self.set_status(format!("No Junk folder on {names}: those were left where they are"));
                }
                cx.notify();
                return;
            }
        }
        self.move_threads(ids, MoveTarget::Role(FolderRole::Junk), cx);
    }

    // ---- the open conversation -----------------------------------------------------

    /// Whether the keys that scroll the reader have a conversation to act on.
    fn reader_open(&self) -> bool {
        self.selected_thread_id.is_some() && self.multi_selected.len() <= 1
    }

    /// Scrolls the reader to the offset `target(offset, viewport height, max scroll)`.
    fn scroll_reader(&mut self, cx: &mut Context<Self>, target: impl Fn(f32, f32, f32) -> f32) {
        if !self.reader_open() {
            return;
        }
        let handle = &self.reader_scroll;
        let offset = clamped_scroll_offset(handle);
        let viewport_h = f32::from(handle.bounds().size.height);
        let max = f32::from(handle.max_offset().height);
        let y = target(f32::from(offset.y), viewport_h, max);
        handle.set_offset(point(offset.x, px(y)));
        cx.notify();
    }

    /// Space: a page down, and at the end of the conversation on to the next unread one.
    fn read_next(&mut self, cx: &mut Context<Self>) {
        if !self.reader_open() {
            return;
        }
        let offset = f32::from(clamped_scroll_offset(&self.reader_scroll).y);
        let max = f32::from(self.reader_scroll.max_offset().height);
        if !scrolled_to_bottom(offset, max) {
            self.scroll_reader(cx, |y, h, max| page_scroll_offset(y, h, max, true));
            return;
        }
        let visible = self.visible_thread_indices();
        let Some(pos) = self.selected_thread_id.as_deref().and_then(|id| {
            visible.iter().position(|&i| self.store.threads[i].id == id)
        }) else {
            return;
        };
        let next = visible
            .iter()
            .enumerate()
            .skip(pos + 1)
            .find(|&(_, &i)| self.store.threads[i].unread);
        match next {
            Some((at, &i)) => {
                let id = self.store.threads[i].id.clone();
                self.thread_list_scroll.scroll_to_item(at, ScrollStrategy::Center);
                self.select_thread(id, cx);
            }
            None => {
                self.set_status("No more unread conversations");
                cx.notify();
            }
        }
    }

    /// Scrolls to the next or previous message of the open conversation, opening it
    /// first if it is folded away.
    fn step_message(&mut self, forward: bool, cx: &mut Context<Self>) {
        if !self.reader_open() {
            return;
        }
        let Some(idx) = self.selected_thread_index() else {
            return;
        };
        let headers = self.reader_header_children.clone();
        // The header list is from the last frame; it must be this conversation's.
        let Some((first, _)) = headers.first() else {
            return;
        };
        if !self.store.threads[idx].messages.iter().any(|m| m.id == *first) {
            return;
        }
        let handle = &self.reader_scroll;
        let shift = f32::from(clamped_scroll_offset(handle).y - handle.bounds().top());
        let mut tops = Vec::with_capacity(headers.len());
        for (_, child) in &headers {
            let Some(bounds) = handle.bounds_for_item(*child) else {
                return;
            };
            tops.push(f32::from(bounds.top()) + shift);
        }
        let cursor = self
            .reader_cursor
            .as_ref()
            .and_then(|id| headers.iter().position(|(h, _)| h == id));
        let viewport_h = f32::from(handle.bounds().size.height);
        let Some(target) = message_to_jump_to(&tops, cursor, viewport_h, forward) else {
            return;
        };
        let (message_id, child) = headers[target].clone();
        if self.collapsed_messages.contains(&message_id) {
            // Its own header keeps its place when it opens; only later ones move. The
            // jump waits for the next layout, and a second frame follows it so the
            // pinned header catches up.
            self.toggle_message_collapsed(message_id.clone(), cx);
            self.reader_scroll.scroll_to_top_of_item(child);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        } else if let Some(bounds) = self.reader_scroll.bounds_for_item(child) {
            let handle = &self.reader_scroll;
            let max = f32::from(handle.max_offset().height);
            let y = f32::from(handle.bounds().top() - bounds.top()).clamp(-max.max(0.0), 0.0);
            handle.set_offset(point(handle.offset().x, px(y)));
        }
        self.reader_cursor = Some(message_id);
        cx.notify();
    }

    // ---- the Move to dialog --------------------------------------------------------

    /// The folders offered for `ids` that match what was typed.
    pub(super) fn filtered_move_targets(&self, ids: &[String]) -> Vec<(String, MoveTarget)> {
        let query = self.move_filter.as_str().trim().to_lowercase();
        self.move_targets(ids)
            .into_iter()
            .filter(|(label, _)| query.is_empty() || label.to_lowercase().contains(&query))
            .collect()
    }

    pub(super) fn close_move_dialog(&mut self) {
        self.move_dialog = None;
        self.move_filter.clear();
        self.move_index = 0;
        if self.active_input == ActiveInput::MoveFilter {
            self.active_input = ActiveInput::None;
        }
    }

    /// Up, Down and Enter in the Move to dialog; typing goes to its filter box.
    /// Returns whether the key was used.
    pub(super) fn move_dialog_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(ids) = self.move_dialog.clone() else {
            return false;
        };
        let targets = self.filtered_move_targets(&ids);
        match key {
            "down" | "up" => {
                if !targets.is_empty() {
                    self.move_index = if key == "down" {
                        (self.move_index + 1).min(targets.len() - 1)
                    } else {
                        self.move_index.saturating_sub(1)
                    };
                    self.move_scroll.scroll_to_item(self.move_index);
                }
                cx.notify();
                true
            }
            "enter" => {
                if let Some((_, target)) = targets.get(self.move_index) {
                    self.move_threads(ids, target.clone(), cx);
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_keeps_some_overlap_and_stops_at_the_ends() {
        // 600px viewport: the overlap is 60 clamped to 56, so a page is 544.
        assert_eq!(page_scroll_offset(0.0, 600.0, 5000.0, true), -544.0);
        assert_eq!(page_scroll_offset(-544.0, 600.0, 5000.0, true), -1088.0);
        assert_eq!(page_scroll_offset(-1088.0, 600.0, 5000.0, false), -544.0);
        // Nearly at the end: no further than the end.
        assert_eq!(page_scroll_offset(-4900.0, 600.0, 5000.0, true), -5000.0);
        assert_eq!(page_scroll_offset(-100.0, 600.0, 5000.0, false), 0.0);
        // Content that fits does not scroll.
        assert_eq!(page_scroll_offset(0.0, 600.0, 0.0, true), 0.0);
        // A tiny viewport still moves.
        assert!(page_scroll_offset(0.0, 40.0, 1000.0, true) < 0.0);
    }

    #[test]
    fn the_bottom_is_reached_within_a_pixel() {
        assert!(scrolled_to_bottom(0.0, 0.0));
        assert!(scrolled_to_bottom(-999.5, 1000.0));
        assert!(!scrolled_to_bottom(-900.0, 1000.0));
        assert!(!scrolled_to_bottom(0.0, 1000.0));
    }

    #[test]
    fn stepping_goes_to_the_neighbouring_header() {
        // Headers 8px, 300px and 900px from the top of the viewport.
        let tops = [8.0, 300.0, 900.0];
        assert_eq!(message_to_jump_to(&tops, None, 600.0, true), Some(1));
        assert_eq!(message_to_jump_to(&tops, None, 600.0, false), None);
        // Scrolled so the second header is at the top: next is the third, previous the first.
        let tops = [-292.0, 0.0, 600.0];
        assert_eq!(message_to_jump_to(&tops, None, 600.0, true), Some(2));
        assert_eq!(message_to_jump_to(&tops, None, 600.0, false), Some(0));
        // Half way down the second message, back goes to its start first.
        let tops = [-700.0, -200.0, 400.0];
        assert_eq!(message_to_jump_to(&tops, None, 600.0, false), Some(1));
        assert_eq!(message_to_jump_to(&tops, None, 600.0, true), Some(2));
        // Nothing after the last.
        let tops = [-700.0, -400.0, 0.0];
        assert_eq!(message_to_jump_to(&tops, None, 600.0, true), None);
    }

    #[test]
    fn stepping_moves_on_when_the_end_stops_a_header_short_of_the_top() {
        // The scroll ended with the 2nd and 3rd headers still on screen: after a step
        // to the 2nd, the next step must reach the 3rd, not stay on the 2nd.
        let tops = [-900.0, 200.0, 450.0];
        assert_eq!(message_to_jump_to(&tops, None, 600.0, true), Some(1));
        assert_eq!(message_to_jump_to(&tops, Some(1), 600.0, true), Some(2));
        // A cursor that has scrolled out of view is ignored.
        let tops = [-900.0, -800.0, 450.0];
        assert_eq!(message_to_jump_to(&tops, Some(1), 600.0, true), Some(2));
        let tops = [-900.0, 700.0, 950.0];
        assert_eq!(message_to_jump_to(&tops, Some(1), 600.0, true), Some(1));
    }

    fn mailbox(account: &str, name: &str, role: Option<FolderRole>) -> MailboxInfo {
        MailboxInfo {
            account_id: account.into(),
            name: name.into(),
            delimiter: Some("/".into()),
            role,
            unread_count: 0,
        }
    }

    #[test]
    fn accounts_without_a_junk_folder_are_named_once() {
        let boxes = [
            mailbox("a", "Spam", Some(FolderRole::Junk)),
            mailbox("a", "INBOX", Some(FolderRole::Inbox)),
            mailbox("b", "INBOX", Some(FolderRole::Inbox)),
            mailbox("b", "Spam stuff", None),
        ];
        assert_eq!(accounts_without_junk(&boxes, &["a", "b", "b"]), vec!["b".to_string()]);
        assert!(accounts_without_junk(&boxes, &["a"]).is_empty());
        assert_eq!(accounts_without_junk(&[], &["a"]), vec!["a".to_string()]);
    }
}
