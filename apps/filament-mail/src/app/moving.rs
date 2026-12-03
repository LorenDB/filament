//! Choosing several conversations, and moving them: bulk actions, the "Move to" dialog,
//! and dragging conversations onto a folder.

use super::*;

/// Conversations being dragged from the list.
#[derive(Clone)]
pub(super) struct ThreadDrag {
    pub ids: Vec<String>,
}

/// What follows the pointer while dragging.
pub(super) struct DragGhost {
    label: String,
    theme: FilamentTheme,
}

impl DragGhost {
    pub fn new(label: String, theme: FilamentTheme) -> Self {
        Self { label, theme }
    }
}

/// What the dragged conversations are called while dragging.
pub(super) fn drag_label(ids: &[String], store: &MailStore) -> String {
    match ids {
        [one] => store
            .threads
            .iter()
            .find(|t| t.id == *one)
            .map(|t| t.subject.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "(no subject)".to_string()),
        many => format!("{} conversations", many.len()),
    }
}

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(280.0))
            .px(px(10.0))
            .py(px(6.0))
            .bg(self.theme.surf2)
            .border_1()
            .border_color(self.theme.line2)
            .shadow_md()
            .text_color(self.theme.ink)
            .text_size(self.theme.sz(13.0))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(self.label.clone())
    }
}

/// Where conversations can be moved to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MoveTarget {
    Role(FolderRole),
    Mailbox { account_id: String, name: String },
}

/// Roles a conversation can be filed under by hand.
const MOVE_ROLES: [FolderRole; 4] = [
    FolderRole::Inbox,
    FolderRole::Archive,
    FolderRole::Junk,
    FolderRole::Trash,
];

impl MailApp {
    /// The conversations an action applies to: the chosen set, else the open one.
    pub(super) fn bulk_ids(&self) -> Vec<String> {
        if self.selection_bar_visible() {
            self.multi_selected.clone()
        } else {
            self.selected_thread_id.iter().cloned().collect()
        }
    }

    pub(super) fn clear_multi(&mut self, cx: &mut Context<Self>) {
        self.selection_mode = None;
        if !self.multi_selected.is_empty() {
            self.multi_selected.clear();
            self.multi_anchor = None;
            cx.notify();
        }
    }

    /// A click on a conversation row: Ctrl adds or removes it, Shift extends from the
    /// last one clicked, a plain click opens it alone (in selection mode, chooses it).
    pub(super) fn click_thread_row(&mut self, id: String, ev: &ClickEvent, cx: &mut Context<Self>) {
        let mods = ev.modifiers();
        if self.selection_mode_on() && !mods.shift {
            self.toggle_selection(id, cx);
        } else if mods.secondary() || mods.control {
            if self.multi_selected.is_empty()
                && let Some(open) = self.selected_thread_id.clone()
                && open != id
            {
                self.multi_selected.push(open);
            }
            if let Some(at) = self.multi_selected.iter().position(|i| *i == id) {
                self.multi_selected.remove(at);
            } else {
                self.multi_selected.push(id.clone());
            }
            self.multi_anchor = Some(id);
            cx.notify();
        } else if mods.shift {
            let anchor = self
                .multi_anchor
                .clone()
                .or_else(|| self.selected_thread_id.clone())
                .unwrap_or_else(|| id.clone());
            let visible = self.visible_thread_indices();
            let ids: Vec<&String> = visible.iter().map(|&i| &self.store.threads[i].id).collect();
            let from = ids.iter().position(|i| **i == anchor);
            let to = ids.iter().position(|i| **i == id);
            if let (Some(a), Some(b)) = (from, to) {
                let (lo, hi) = (a.min(b), a.max(b));
                self.multi_selected = ids[lo..=hi].iter().map(|i| (*i).clone()).collect();
            }
            self.multi_anchor = Some(anchor);
            cx.notify();
        } else {
            self.multi_selected.clear();
            self.selection_mode = None;
            self.multi_anchor = Some(id.clone());
            self.select_thread(id, cx);
        }
    }

    pub(super) fn select_all_visible(&mut self, cx: &mut Context<Self>) {
        let visible = self.visible_thread_indices();
        self.multi_selected = visible.iter().map(|&i| self.store.threads[i].id.clone()).collect();
        self.multi_anchor = self.multi_selected.first().cloned();
        cx.notify();
    }

    // ---- bulk actions --------------------------------------------------------------

    pub(super) fn archive_threads(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let mut undos = Vec::new();
        let mut count = 0;
        for id in ids {
            let source = self.action_source(id);
            let before = self.begin_undoable_move(id);
            if self.store.archive_thread(id, &source) {
                count += 1;
                undos.extend(self.hold_move(before, id, &source, FolderRole::Archive));
            }
        }
        self.finish_bulk(count, "Archived", undos, cx);
    }

    pub(super) fn delete_threads(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let source = self.folder_selection.clone();
        if source == FolderSelection::Role(FolderRole::Trash) {
            // Deleting from Trash is for good: one question for all of them.
            self.request_permanent_delete(ids.to_vec(), cx);
            return;
        }
        let mut undos = Vec::new();
        let mut count = 0;
        for id in ids {
            // A search's match in Trash is only deleted for good from Trash itself.
            let source = self.action_source(id);
            if source == FolderSelection::Role(FolderRole::Trash) {
                continue;
            }
            let before = self.begin_undoable_move(id);
            if self.store.delete_thread(id, &source) {
                count += 1;
                undos.extend(self.hold_move(before, id, &source, FolderRole::Trash));
            }
        }
        self.finish_bulk(count, "Moved to Trash:", undos, cx);
    }

    fn finish_bulk(&mut self, count: usize, verb: &str, undos: Vec<UndoAction>, cx: &mut Context<Self>) {
        if count == 0 {
            return;
        }
        self.multi_selected.clear();
        let text = format!("{verb} {count} conversation{}", if count == 1 { "" } else { "s" });
        if undos.is_empty() {
            self.set_status(text);
        } else {
            self.set_status_undo(text, UndoAction::Many(undos));
        }
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    pub(super) fn set_threads_unread(&mut self, ids: &[String], unread: bool, cx: &mut Context<Self>) {
        let mut undos = Vec::new();
        for id in ids {
            let Some((was_unread, flagged)) = self
                .store
                .threads
                .iter()
                .find(|t| t.id == *id)
                .map(|t| (t.unread, t.flagged))
            else {
                continue;
            };
            if was_unread == unread {
                continue;
            }
            self.store.set_thread_flags(id, unread, flagged);
            if !self.demo_mode {
                self.persist_and_push_flags(id, unread, flagged, cx);
            }
            undos.push(UndoAction::Flags { thread_id: id.clone(), unread: was_unread, flagged });
        }
        let n = undos.len();
        if n > 0 {
            self.set_status_undo(
                format!(
                    "Marked {n} conversation{} {}",
                    if n == 1 { "" } else { "s" },
                    if unread { "unread" } else { "read" }
                ),
                UndoAction::Many(undos),
            );
        }
        cx.notify();
    }

    pub(super) fn flag_threads(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let all_flagged = ids
            .iter()
            .filter_map(|id| self.store.threads.iter().find(|t| t.id == *id))
            .all(|t| t.flagged);
        let flag = !all_flagged;
        let mut undos = Vec::new();
        for id in ids {
            let Some((unread, was)) = self
                .store
                .threads
                .iter()
                .find(|t| t.id == *id)
                .map(|t| (t.unread, t.flagged))
            else {
                continue;
            };
            if was == flag {
                continue;
            }
            self.store.set_thread_flags(id, unread, flag);
            if !self.demo_mode {
                self.persist_and_push_flags(id, unread, flag, cx);
            }
            undos.push(UndoAction::Flags { thread_id: id.clone(), unread, flagged: was });
        }
        if !undos.is_empty() {
            self.set_status_undo(
                if flag { "Flagged" } else { "Cleared flags" },
                UndoAction::Many(undos),
            );
        }
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    // ---- moving --------------------------------------------------------------------

    /// The folders `ids` can be moved to: the main ones, and, when they all belong to
    /// one account, that account's own folders.
    pub(super) fn move_targets(&self, ids: &[String]) -> Vec<(String, MoveTarget)> {
        let mut out: Vec<(String, MoveTarget)> = MOVE_ROLES
            .iter()
            .map(|&r| (r.display_name().to_string(), MoveTarget::Role(r)))
            .collect();
        let accounts: HashSet<&str> = ids
            .iter()
            .filter_map(|id| self.store.threads.iter().find(|t| t.id == *id))
            .map(|t| t.account_id.as_str())
            .collect();
        if let [account] = accounts.into_iter().collect::<Vec<_>>()[..] {
            let mut custom: Vec<&MailboxInfo> = self
                .store
                .mailboxes
                .iter()
                .filter(|m| m.account_id == account && m.role.is_none())
                .collect();
            custom.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            for mb in custom {
                out.push((
                    mb.name.clone(),
                    MoveTarget::Mailbox { account_id: mb.account_id.clone(), name: mb.name.clone() },
                ));
            }
        }
        out
    }

    pub(super) fn open_move_dialog(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        self.close_context_menu(cx);
        self.move_dialog = Some(ids);
        self.move_filter.clear();
        self.move_index = 0;
        // A phone would raise its on-screen keyboard over the list, so the filter box
        // is focused there only when tapped.
        self.active_input = if self.mobile_layout { ActiveInput::None } else { ActiveInput::MoveFilter };
        cx.notify();
    }

    pub(super) fn move_threads(&mut self, ids: Vec<String>, target: MoveTarget, cx: &mut Context<Self>) {
        self.close_move_dialog();
        let source = self.folder_selection.clone();
        let label = match &target {
            MoveTarget::Role(r) => r.display_name().to_string(),
            MoveTarget::Mailbox { name, .. } => name.rsplit(['/', '.']).next().unwrap_or(name).to_string(),
        };
        match target {
            MoveTarget::Role(FolderRole::Archive) => self.archive_threads(&ids, cx),
            MoveTarget::Role(FolderRole::Trash) if source == FolderSelection::Role(FolderRole::Trash) => {
                self.set_status("Already in Trash");
            }
            MoveTarget::Role(FolderRole::Trash) => self.delete_threads(&ids, cx),
            MoveTarget::Role(role) => {
                if source == FolderSelection::Role(role) {
                    self.set_status(format!("Already in {label}"));
                } else if self.demo_mode {
                    self.set_status("Sample inbox: this move is not available");
                } else {
                    let mut undos = Vec::new();
                    let mut count = 0;
                    for id in &ids {
                        let before = self.begin_undoable_move(id);
                        if let Some(undo) = self.hold_move(before, id, &self.action_source(id), role) {
                            count += 1;
                            undos.push(undo);
                        }
                    }
                    self.reload_store_from_db(cx);
                    self.finish_bulk(count, &format!("Moved to {label}:"), undos, cx);
                }
            }
            MoveTarget::Mailbox { account_id, name } => {
                if self.demo_mode {
                    self.set_status("Sample inbox: this move is not available");
                } else {
                    let mut count = 0;
                    for id in &ids {
                        if !id.starts_with(&format!("{account_id}::")) {
                            continue;
                        }
                        let refs = self
                            .db
                            .as_ref()
                            .and_then(|db| db.thread_move_refs(id, &self.action_source(id)).ok())
                            .unwrap_or_default();
                        if refs.is_empty() {
                            continue;
                        }
                        for ((acc, mailbox), uids) in group_by_mailbox(refs) {
                            self.submit_imap(
                                &acc,
                                ImapCommand::MoveToMailbox { mailbox, uids, dest: name.clone() },
                            );
                        }
                        self.moving_threads.insert(id.clone());
                        count += 1;
                    }
                    self.multi_selected.clear();
                    if count == 0 {
                        self.set_status("Those conversations can't be moved there");
                    } else {
                        self.set_status(format!("Moving to {label}…"));
                    }
                    self.ensure_valid_selection(cx);
                }
            }
        }
        cx.notify();
    }

    /// A drop on a folder in the rail.
    pub(super) fn drop_on_folder(&mut self, drag: &ThreadDrag, selection: FolderSelection, cx: &mut Context<Self>) {
        let target = match selection {
            FolderSelection::Role(FolderRole::Flagged) | FolderSelection::Role(FolderRole::Drafts) => {
                self.set_status("Conversations can't be moved there");
                cx.notify();
                return;
            }
            FolderSelection::Role(r) => MoveTarget::Role(r),
            FolderSelection::Custom { account_id, mailbox_name } => {
                MoveTarget::Mailbox { account_id, name: mailbox_name }
            }
        };
        self.move_threads(drag.ids.clone(), target, cx);
    }

    // ---- views ---------------------------------------------------------------------

    pub(super) fn render_move_dialog(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        viewport_h: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ids = self.move_dialog.clone().unwrap_or_default();
        let mut list = div().flex().flex_col();
        let targets = self.filtered_move_targets(&ids);
        if targets.is_empty() {
            list = list.child(
                div()
                    .h(theme.sp(34.0))
                    .px(px(20.0))
                    .flex()
                    .items_center()
                    .text_color(theme.mute)
                    .text_size(theme.sz(14.0))
                    .child("No matching folders."),
            );
        }
        for (n, (label, target)) in targets.into_iter().enumerate() {
            let ids = ids.clone();
            let selected = n == self.move_index;
            list = list.child(
                div()
                    .id(SharedString::from(format!("move-to-{n}")))
                    .h(theme.sp(if self.mobile_layout { 44.0 } else { 34.0 }))
                    .px(px(20.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_color(theme.ink)
                    .text_size(theme.sz(14.0))
                    .bg(if selected { theme.selected } else { gpui::transparent_black() })
                    .when(!selected, |row| {
                        row.hover(|s| s.bg(theme.hover))
                            .active(|s| s.bg(theme.pressed))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.move_threads(ids.clone(), target.clone(), cx)
                    }))
                    .child(label),
            );
        }
        let filter_focused = self.active_input == ActiveInput::MoveFilter;
        let count = ids.len();
        fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 380.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(16.0))
                    .pb(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.sz(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if count == 1 {
                                "Move conversation to".to_string()
                            } else {
                                format!("Move {count} conversations to")
                            }),
                    )
                    .child(
                        fl_icon_button(
                            "btn-move-close",
                            Icon::Close,
                            "Close",
                            Some("Esc".into()),
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.close_dialogs(cx))),
                    ),
            )
            .child(
                div()
                    .id("move-filter-field")
                    .mx(px(20.0))
                    .mb(px(8.0))
                    .h(theme.sp(36.0))
                    .px(px(12.0))
                    .bg(theme.bg)
                    .border_1()
                    .border_color(if filter_focused { theme.sig } else { theme.line })
                    .flex()
                    .items_center()
                    .editor_pointer(ActiveInput::MoveFilter, cx)
                    .child(self.move_filter.render_content(
                        "Filter folders…",
                        filter_focused,
                        false,
                        false,
                        14.0,
                        20.0,
                        theme,
                    )),
            )
            .child(fl_yscroll_max(
                &self.move_scroll,
                theme,
                "move-sb",
                dialog_body_max(viewport_h, 120.0, 160.0).min(px(420.0)),
                list.id("move-list").pb(px(12.0)),
            ))
            .into_any_element()
    }

    /// The reading pane while several conversations are chosen.
    pub(super) fn render_bulk_pane(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let n = self.multi_selected.len();
        let in_trash = self.folder_selection == FolderSelection::Role(FolderRole::Trash);
        let action = |id: &'static str, label: &'static str, variant: ButtonVariant| {
            fl_button(id, label, None, variant, theme)
        };
        div()
            .flex_1()
            .h_full()
            .min_w_0()
            .relative()
            .child(self.field_slot.placeholder())
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .child(
                        fl_panel(theme, true, false)
                            .px(px(28.0))
                            .py(px(22.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .text_color(theme.ink)
                                    .text_size(theme.sz(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("{n} conversations selected")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .justify_center()
                                    .gap(px(8.0))
                                    .child(action("bulk-archive", "Archive", ButtonVariant::Secondary).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            let ids = this.bulk_ids();
                                            this.archive_threads(&ids, cx)
                                        }),
                                    ))
                                    .when(!in_trash, |d| {
                                        d.child(action("bulk-delete", "Delete", ButtonVariant::Danger).on_click(
                                            cx.listener(|this, _, _, cx| {
                                                let ids = this.bulk_ids();
                                                this.delete_threads(&ids, cx)
                                            }),
                                        ))
                                    })
                                    .child(action("bulk-read", "Mark read", ButtonVariant::Secondary).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            let ids = this.bulk_ids();
                                            this.set_threads_unread(&ids, false, cx)
                                        }),
                                    ))
                                    .child(action("bulk-unread", "Mark unread", ButtonVariant::Secondary).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            let ids = this.bulk_ids();
                                            this.set_threads_unread(&ids, true, cx)
                                        }),
                                    ))
                                    .child(action("bulk-flag", "Flag", ButtonVariant::Secondary).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            let ids = this.bulk_ids();
                                            this.flag_threads(&ids, cx)
                                        }),
                                    ))
                                    .child(action("bulk-move", "Move to…", ButtonVariant::Secondary).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            let ids = this.bulk_ids();
                                            this.open_move_dialog(ids, cx)
                                        }),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(8.0))
                                    .child(action("bulk-all", "Select all", ButtonVariant::Ghost).on_click(
                                        cx.listener(|this, _, _, cx| this.select_all_visible(cx)),
                                    ))
                                    .child(action("bulk-clear", "Clear selection", ButtonVariant::Ghost).on_click(
                                        cx.listener(|this, _, _, cx| this.clear_multi(cx)),
                                    )),
                            ),
                    ),
            )
            .into_any_element()
    }
}
