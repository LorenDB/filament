//! Choosing conversations. A long press on a row (phone layout), a tap on a
//! row's initial, "Select" in a row's menu, `x`, Shift+Down/Up or Ctrl+A starts
//! selection mode: rows show checkboxes, a tap toggles a row instead of opening
//! it, and a bar over the list (the phone's top bar) counts the chosen rows and
//! acts on them, as do the triage keys. Down and Up move a cursor instead of
//! opening conversations. Escape, an action, or leaving the folder ends it.
//!
//! `multi_selected` is the selection, shared with Ctrl/Shift-click, which shows
//! the same bar once two or more are chosen (and keeps opening a row on a plain
//! click).

use super::context_menu::ContextTarget;
use super::mobile::trigger_haptic;
use super::*;
use gpui::{Div, Hsla};

/// Selection mode: where it started (it ends when the folder or account
/// changes) and the keyboard's place in the list.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SelectionMode {
    folder: FolderSelection,
    account: Option<String>,
    /// The row `x` toggles and Down/Up move from; set once the keyboard is used.
    cursor: Option<String>,
}

/// What the selection bar's buttons do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BarAction {
    Archive,
    Delete,
    /// Mark read (`false`) or unread (`true`).
    SetUnread(bool),
    Flag,
    Move,
    /// The conversation menu, for the selection.
    More,
}

/// How many of the phone selection bar's `actions` buttons (More last) fit in a
/// bar `width` wide beside Cancel, "All" and the count `label`, which comes
/// first: the others wait in More, the last ones first. More always stays.
pub(super) fn phone_bar_buttons(width: f32, label: &str, actions: usize) -> usize {
    // Padding, Cancel, the label's left pad, "All" and the gaps between them.
    const FIXED: f32 = 8.0 + PHONE_BAR_BUTTON + 4.0 + 46.0 + 3.0 * 2.0;
    // 14px semibold, a little generously, so the count is never cut.
    let label_w = label.chars().count() as f32 * 8.2 + 4.0;
    let room = (width - FIXED - label_w).max(0.0);
    let fit = ((room + 2.0) / (PHONE_BAR_BUTTON + 2.0)).floor() as usize;
    fit.clamp(1, actions.max(1))
}

/// Side of the phone selection bar's buttons: a fingertip.
const PHONE_BAR_BUTTON: f32 = 44.0;

/// Adds `id` to `ids`, or takes it out.
pub(super) fn toggle_id(ids: &mut Vec<String>, id: &str) {
    if let Some(at) = ids.iter().position(|i| i == id) {
        ids.remove(at);
    } else {
        ids.push(id.to_string());
    }
}

/// Shift+Down/Up: chooses the row at `from` and the one `delta` away, keeping
/// everything already chosen, and returns where the cursor goes. With no `from`
/// it starts at the first row (the last, going up).
pub(super) fn extend_selection(
    chosen: &mut Vec<String>,
    rows: &[String],
    from: Option<usize>,
    delta: isize,
) -> Option<usize> {
    let last = rows.len().checked_sub(1)?;
    let to = match from {
        Some(at) => (at as isize + delta).clamp(0, last as isize) as usize,
        None if delta < 0 => last,
        None => 0,
    };
    for at in from.into_iter().chain([to]) {
        if !chosen.contains(&rows[at]) {
            chosen.push(rows[at].clone());
        }
    }
    Some(to)
}

/// The letter a row's square shows: the sender's first letter or digit.
pub(super) fn sender_initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_string())
}

/// A check mark filling `size` square.
pub(super) fn check_mark(size: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let s = f32::from(bounds.size.width.min(bounds.size.height));
            let origin = bounds.origin;
            let pt = |x: f32, y: f32| point(origin.x + px(x * s), origin.y + px(y * s));
            let mut path = PathBuilder::stroke(px((s * 0.13).max(1.5)));
            path.move_to(pt(0.14, 0.52));
            path.line_to(pt(0.40, 0.77));
            path.line_to(pt(0.86, 0.25));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_shrink_0()
    .w(px(size))
    .h(px(size))
    .into_any_element()
}

impl MailApp {
    /// Starts selection mode here, keeping the cursor if it is already on.
    fn start_selection_mode(&mut self) {
        if self.selection_mode.is_none() {
            self.selection_mode = Some(SelectionMode {
                folder: self.folder_selection.clone(),
                account: self.active_account.clone(),
                cursor: None,
            });
        }
    }

    fn set_selection_cursor(&mut self, id: Option<String>) {
        if let Some(mode) = self.selection_mode.as_mut() {
            mode.cursor = id;
        }
    }

    /// The row the keyboard cursor is on, drawn while choosing.
    pub(super) fn is_selection_cursor(&self, id: &str) -> bool {
        self.selection_bar_visible()
            && self
                .selection_mode
                .as_ref()
                .and_then(|mode| mode.cursor.as_deref())
                == Some(id)
    }

    /// Selection mode: rows show checkboxes and a tap toggles one.
    pub(super) fn selection_mode_on(&self) -> bool {
        self.selection_mode.is_some() && !self.multi_selected.is_empty()
    }

    /// The selection bar replaces the list header: in selection mode, and while
    /// Ctrl/Shift-click has chosen two or more.
    pub(super) fn selection_bar_visible(&self) -> bool {
        self.selection_mode_on() || self.multi_selected.len() > 1
    }

    /// Chooses `id`, or un-chooses it, starting selection mode if needed. The
    /// last one un-chosen ends it.
    pub(super) fn toggle_selection(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.selection_bar_visible() {
            // One row left over from Ctrl-click is not a selection.
            self.multi_selected.clear();
        }
        self.start_selection_mode();
        toggle_id(&mut self.multi_selected, &id);
        self.multi_anchor = Some(id);
        if self.multi_selected.is_empty() {
            self.selection_mode = None;
        }
        cx.notify();
    }

    /// Starts selection mode with `id` chosen (it stays chosen if it was).
    pub(super) fn enter_selection(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selection_bar_visible() && self.multi_selected.contains(&id) {
            self.start_selection_mode();
            cx.notify();
        } else {
            self.toggle_selection(id, cx);
        }
    }

    pub(super) fn end_selection(&mut self, cx: &mut Context<Self>) {
        self.selection_mode = None;
        self.multi_selected.clear();
        self.multi_anchor = None;
        cx.notify();
    }

    /// Chooses every listed conversation (Ctrl+A, the bar's Select all).
    pub(super) fn select_all_conversations(&mut self, cx: &mut Context<Self>) {
        if self.show_onboarding {
            return;
        }
        self.select_all_visible(cx);
        if !self.multi_selected.is_empty() {
            self.start_selection_mode();
        }
    }

    /// The listed conversations, top to bottom.
    fn listed_ids(&self) -> Vec<String> {
        self.visible_thread_indices()
            .into_iter()
            .map(|i| self.store.threads[i].id.clone())
            .collect()
    }

    /// Where the keyboard is in `rows`: the cursor, else the open conversation,
    /// else the row chosen last.
    fn keyboard_row(&self, rows: &[String]) -> Option<usize> {
        let cursor = self.selection_mode.as_ref().and_then(|m| m.cursor.clone());
        [
            cursor,
            self.selected_thread_id.clone(),
            self.multi_anchor.clone(),
        ]
        .into_iter()
        .flatten()
        .find_map(|id| rows.iter().position(|r| *r == id))
    }

    /// Puts the keyboard cursor on `rows[at]` and scrolls it into view.
    fn move_selection_cursor(&mut self, rows: &[String], at: usize, cx: &mut Context<Self>) {
        self.set_selection_cursor(Some(rows[at].clone()));
        self.thread_list_scroll
            .scroll_to_item(at, ScrollStrategy::Top);
        cx.notify();
    }

    /// The selection keys; and, while a selection is shown, Down/Up (which move
    /// the cursor without opening anything) and the triage keys (which act on
    /// every chosen conversation, like the bar's buttons).
    pub(super) fn run_selection_command(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.show_onboarding {
            return;
        }
        let rows = self.listed_ids();
        match command {
            Command::SelectAll => self.select_all_conversations(cx),
            Command::ToggleSelection => {
                let Some(at) = self.keyboard_row(&rows).or((!rows.is_empty()).then_some(0)) else {
                    return;
                };
                self.toggle_selection(rows[at].clone(), cx);
                self.move_selection_cursor(&rows, at, cx);
            }
            Command::ExtendSelectionDown | Command::ExtendSelectionUp => {
                let delta = if command == Command::ExtendSelectionDown {
                    1
                } else {
                    -1
                };
                if !self.selection_bar_visible() {
                    // One row left over from Ctrl-click is not a selection.
                    self.multi_selected.clear();
                }
                let from = self.keyboard_row(&rows);
                let Some(to) = extend_selection(&mut self.multi_selected, &rows, from, delta)
                else {
                    return;
                };
                self.start_selection_mode();
                self.multi_anchor = Some(rows[to].clone());
                self.move_selection_cursor(&rows, to, cx);
            }
            Command::NextThread | Command::PreviousThread => {
                let Some(last) = rows.len().checked_sub(1) else {
                    return;
                };
                let delta = if command == Command::NextThread {
                    1
                } else {
                    -1
                };
                let to = match self.keyboard_row(&rows) {
                    Some(at) => (at as isize + delta).clamp(0, last as isize) as usize,
                    None if delta < 0 => last,
                    None => 0,
                };
                self.start_selection_mode();
                self.move_selection_cursor(&rows, to, cx);
            }
            Command::Archive | Command::Delete | Command::ToggleFlag | Command::ToggleUnread => {
                let actions = self.bar_actions();
                let action = match command {
                    Command::Archive => Some(BarAction::Archive),
                    Command::Delete => Some(BarAction::Delete),
                    Command::ToggleFlag => Some(BarAction::Flag),
                    _ => actions
                        .iter()
                        .copied()
                        .find(|a| matches!(a, BarAction::SetUnread(_))),
                };
                match action {
                    Some(action) if actions.contains(&action) => {
                        self.run_bar_action(action, Point::default(), cx)
                    }
                    // Says why several can't be deleted from the Trash.
                    Some(BarAction::Delete) => {
                        let ids = self.multi_selected.clone();
                        self.delete_threads(&ids, cx);
                    }
                    _ => {
                        self.set_status("Already archived");
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
    }

    /// Keeps the selection to conversations still listed; leaving the folder or
    /// account ends selection mode.
    pub(super) fn prune_selection(&mut self) {
        if self.selection_mode.as_ref().is_some_and(|mode| {
            mode.folder != self.folder_selection || mode.account != self.active_account
        }) {
            self.multi_selected.clear();
        }
        if !self.multi_selected.is_empty() {
            let listed: HashSet<String> = self
                .visible_thread_indices()
                .into_iter()
                .map(|i| self.store.threads[i].id.clone())
                .collect();
            self.multi_selected.retain(|id| listed.contains(id));
        }
        if self.multi_selected.is_empty() {
            self.selection_mode = None;
            self.multi_anchor = None;
        }
    }

    /// A right click (a long press on a touchscreen) on a conversation row: in
    /// the phone layout it chooses the row, elsewhere it opens the row's menu.
    pub(super) fn thread_row_right_click(
        &self,
        id: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            if this.mobile_layout {
                this.close_context_menu(cx);
                this.toggle_selection(id.clone(), cx);
                trigger_haptic();
            } else {
                this.open_context_menu(ev.position, ContextTarget::Thread(id.clone()), cx);
            }
        })
    }

    /// The square at the start of a conversation row: the sender's initial, or
    /// while choosing, a checkbox. A tap on it chooses the row; in the phone
    /// layout it is a full-height touch target.
    pub(super) fn render_row_select_box(
        &self,
        thread_id: &str,
        initial: String,
        unread: bool,
        mobile: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact = self.config.compact_list && !mobile;
        let selecting = self.selection_bar_visible();
        let checked = selecting && self.multi_selected.iter().any(|i| i == thread_id);
        let size = theme.sf(if mobile {
            36.0
        } else if compact {
            24.0
        } else {
            28.0
        });
        let tile = div()
            .w(px(size))
            .h(px(size))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center();
        let tile = if checked {
            tile.bg(theme.sig)
                .child(check_mark(size * 0.62, theme.on_sig))
        } else if selecting {
            tile.border_1().border_color(theme.line2)
        } else {
            tile.bg(theme.surf2)
                .text_color(if unread { theme.ink } else { theme.mute })
                .text_size(theme.sz(if mobile { 15.0 } else { 13.0 }))
                .font_weight(FontWeight::SEMIBOLD)
                .child(initial)
        };
        let id = thread_id.to_string();
        div()
            .id(SharedString::from(format!("select-{thread_id}")))
            .flex_shrink_0()
            .h_full()
            .pl(px(11.0))
            .pr(px(if mobile { 2.0 } else { 0.0 }))
            .pt(px(if compact { 7.0 } else { 10.0 }))
            .cursor_pointer()
            .when(!mobile, |d| {
                d.tooltip(fl_tooltip(
                    if checked { "Deselect" } else { "Select" },
                    None,
                    theme,
                ))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_selection(id.clone(), cx);
            }))
            .child(tile)
            .into_any_element()
    }

    /// The bar's buttons, in order, for what is chosen and where.
    fn bar_actions(&self) -> Vec<BarAction> {
        let chosen = || {
            self.store
                .threads
                .iter()
                .filter(|t| self.multi_selected.contains(&t.id))
        };
        let mut actions = Vec::new();
        if self.folder_selection != FolderSelection::Role(FolderRole::Archive) {
            actions.push(BarAction::Archive);
        }
        // Several at once can't be deleted for good: that is one at a time.
        if self.folder_selection != FolderSelection::Role(FolderRole::Trash) {
            actions.push(BarAction::Delete);
        }
        actions.push(BarAction::SetUnread(!chosen().any(|t| t.unread)));
        actions.push(BarAction::Flag);
        actions.push(BarAction::Move);
        actions.push(BarAction::More);
        actions
    }

    fn run_bar_action(
        &mut self,
        action: BarAction,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let ids = self.multi_selected.clone();
        if ids.is_empty() {
            return;
        }
        match action {
            BarAction::Archive => self.archive_threads(&ids, cx),
            BarAction::Delete => self.delete_threads(&ids, cx),
            BarAction::SetUnread(unread) => self.set_threads_unread(&ids, unread, cx),
            BarAction::Flag => self.flag_threads(&ids, cx),
            BarAction::Move => {
                // The selection stays until a folder is chosen.
                self.open_move_dialog(ids, cx);
                return;
            }
            BarAction::More => {
                self.open_context_menu(position, ContextTarget::Thread(ids[0].clone()), cx);
                return;
            }
        }
        self.end_selection(cx);
    }

    /// An icon button of the selection bar.
    fn bar_button(
        &self,
        action: BarAction,
        side: f32,
        tooltips: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let all_flagged = {
            let mut chosen = self
                .store
                .threads
                .iter()
                .filter(|t| self.multi_selected.contains(&t.id))
                .peekable();
            chosen.peek().is_some() && chosen.all(|t| t.flagged)
        };
        let (id, icon, label, color): (&str, Icon, &str, Option<Hsla>) = match action {
            BarAction::Archive => ("sel-archive", Icon::Archive, "Archive", None),
            BarAction::Delete => ("sel-delete", Icon::Trash, "Delete", None),
            BarAction::SetUnread(false) => ("sel-read", Icon::MailOpen, "Mark read", None),
            BarAction::SetUnread(true) => ("sel-unread", Icon::MailUnread, "Mark unread", None),
            BarAction::Flag if all_flagged => (
                "sel-flag",
                Icon::FlagFilled,
                "Clear flags",
                Some(theme.warn),
            ),
            BarAction::Flag => ("sel-flag", Icon::Flag, "Flag", None),
            BarAction::Move => ("sel-move", Icon::Folder, "Move to…", None),
            BarAction::More => ("sel-more", Icon::More, "More", None),
        };
        let button = if action == BarAction::Delete {
            fl_icon_button_untipped_hover(
                id,
                icon,
                ButtonVariant::Ghost,
                Some(theme.mute),
                theme.danger,
                Some(theme.danger.opacity(0.12)),
                None,
                theme,
            )
        } else {
            fl_icon_button_untipped(id, icon, ButtonVariant::Ghost, color, theme)
        };
        button
            .w(px(side))
            .h(px(side))
            .flex_shrink_0()
            .when(tooltips, |b| b.tooltip(fl_tooltip(label, None, theme)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                this.run_bar_action(action, ev.position(), cx);
            }))
            .into_any_element()
    }

    fn selection_count_text(&self) -> String {
        format!("{} selected", self.multi_selected.len())
    }

    fn selection_count_label(&self, theme: &FilamentTheme) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(theme.ink)
            .text_size(theme.sz(14.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(self.selection_count_text())
    }

    /// The selection bar over the list, in place of the search box (desktop and
    /// tablet layouts).
    pub(super) fn render_selection_bar(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let side = f32::from(theme.target(32.0));
        let mut actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(2.0));
        for action in self.bar_actions() {
            actions = actions.child(self.bar_button(action, side, true, theme, cx));
        }
        div()
            .id("selection-bar")
            .w_full()
            .px(px(12.0))
            .pt(px(10.0))
            .pb(px(6.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .border_b_1()
            .border_color(theme.line.opacity(0.45))
            .child(
                div()
                    .h(theme.sp(34.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        fl_icon_button(
                            "sel-cancel",
                            Icon::Close,
                            "Cancel selection",
                            Some("Esc".into()),
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .w(px(side))
                        .h(px(side))
                        .flex_shrink_0()
                        .on_click(cx.listener(|this, _, _, cx| this.end_selection(cx))),
                    )
                    .child(self.selection_count_label(theme))
                    .child(
                        fl_button("sel-all", "Select all", None, ButtonVariant::Ghost, theme)
                            .flex_shrink_0()
                            .tooltip(fl_tooltip(
                                "Select all",
                                self.hint(Command::SelectAll),
                                theme,
                            ))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.select_all_conversations(cx)),
                            ),
                    ),
            )
            .child(actions)
            .into_any_element()
    }

    /// The phone top bar while choosing: Cancel, the count, Select all and the
    /// actions. The count comes first: actions that leave it no room are left to
    /// More, Move and Flag first.
    pub(super) fn render_mobile_selection_bar(
        &self,
        theme: &FilamentTheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const SIDE: f32 = PHONE_BAR_BUTTON;
        let all_actions = self.bar_actions();
        let shown = phone_bar_buttons(width, &self.selection_count_text(), all_actions.len());
        let mut actions = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let (more, rest) = all_actions.split_last().expect("the bar always has More");
        for &action in rest.iter().take(shown - 1).chain([more]) {
            actions = actions.child(self.bar_button(action, SIDE, false, theme, cx));
        }
        div()
            .id("mobile-selection-bar")
            .h(px(MOBILE_TOP_BAR_HEIGHT))
            .w_full()
            .px(px(4.0))
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .child(
                fl_icon_button_untipped(
                    "mobile-sel-cancel",
                    Icon::Close,
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .w(px(44.0))
                .h(px(44.0))
                .flex_shrink_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.end_selection(cx))),
            )
            .child(self.selection_count_label(theme).pl(px(4.0)))
            .child(
                fl_button("mobile-sel-all", "All", None, ButtonVariant::Ghost, theme)
                    .h(px(SIDE))
                    .flex_shrink_0()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.select_all_conversations(cx))),
            )
            .child(actions)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_adds_and_removes() {
        let mut ids = vec!["a".to_string()];
        toggle_id(&mut ids, "b");
        assert_eq!(ids, ["a", "b"]);
        toggle_id(&mut ids, "a");
        assert_eq!(ids, ["b"]);
        toggle_id(&mut ids, "b");
        assert!(ids.is_empty());
    }

    #[test]
    fn the_phone_bar_keeps_room_for_the_count() {
        // 400px less one window control: Archive, Delete and More.
        assert_eq!(phone_bar_buttons(356.0, "2 selected", 6), 3);
        assert_eq!(phone_bar_buttons(320.0, "2 selected", 6), 2);
        // Wide enough for everything.
        assert_eq!(phone_bar_buttons(600.0, "2 selected", 6), 6);
        assert_eq!(phone_bar_buttons(600.0, "2 selected", 5), 5);
        // However narrow, More stays.
        assert_eq!(phone_bar_buttons(200.0, "1234 selected", 6), 1);
        // What is shown always leaves the label its width.
        for width in [320.0, 360.0, 400.0, 480.0] {
            let label = "10 selected";
            let n = phone_bar_buttons(width, label, 6) as f32;
            let used = 8.0 + 44.0 + 4.0 + 46.0 + 6.0 + n * 46.0 - 2.0;
            assert!(
                width - used >= label.len() as f32 * 8.0 || n == 1.0,
                "{width}"
            );
        }
    }

    #[test]
    fn initials_skip_punctuation() {
        assert_eq!(sender_initial("ada lovelace"), "A");
        assert_eq!(sender_initial("\"Élise\""), "É");
        assert_eq!(sender_initial("42 Club"), "4");
        assert_eq!(sender_initial("…"), "?");
    }

    #[test]
    fn shift_arrows_add_rows_and_keep_the_rest() {
        let rows: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let mut chosen = vec!["d".to_string()];
        // From the open row (b) down: b and c join d.
        assert_eq!(extend_selection(&mut chosen, &rows, Some(1), 1), Some(2));
        assert_eq!(chosen, ["d", "b", "c"]);
        // Back up never un-chooses.
        assert_eq!(extend_selection(&mut chosen, &rows, Some(2), -1), Some(1));
        assert_eq!(chosen, ["d", "b", "c"]);
        // At the ends the cursor stays.
        assert_eq!(extend_selection(&mut chosen, &rows, Some(0), -1), Some(0));
        assert_eq!(chosen, ["d", "b", "c", "a"]);
        // Nothing open: the first row going down, the last going up.
        let mut fresh = Vec::new();
        assert_eq!(extend_selection(&mut fresh, &rows, None, 1), Some(0));
        assert_eq!(fresh, ["a"]);
        let mut fresh = Vec::new();
        assert_eq!(extend_selection(&mut fresh, &rows, None, -1), Some(3));
        assert_eq!(fresh, ["d"]);
        assert_eq!(extend_selection(&mut fresh, &[], None, 1), None);
    }
}
