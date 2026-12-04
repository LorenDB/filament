//! The phone drawer's Folders section: the open account's own folders (every
//! account's in the unified view), nested and collapsible as in the desktop
//! sidebar, in rows a finger can hit.

use super::*;

/// Height of a row in the phone drawer, at 100% zoom: a full touch target.
pub(super) const DRAWER_ROW_HEIGHT: f32 = 44.0;
/// Indent per level of a nested folder.
const NEST_INDENT: f32 = 14.0;
/// Width of the sub-folder toggle: a full touch target beside the name.
const TOGGLE_WIDTH: f32 = 40.0;

impl MailApp {
    /// The Folders heading (tap to fold the section away, + New) and the
    /// folders under it. `None` until an account is set up.
    pub(super) fn render_drawer_folders(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.store.accounts.is_empty() || self.show_onboarding {
            return None;
        }
        let collapsed = self.folders_collapsed;
        let header = div()
            .id("drawer-folders-header")
            .h(theme.sp(DRAWER_ROW_HEIGHT))
            .mt(px(8.0))
            .pr(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("drawer-folders-toggle")
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .pl(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.folders_collapsed = !this.folders_collapsed;
                        cx.notify();
                    }))
                    .child(fl_icon(
                        if collapsed {
                            Icon::ChevronRight
                        } else {
                            Icon::ChevronDown
                        },
                        theme.sf(12.0),
                        theme.mute,
                    ))
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.text(filament_ui::TextStep::Value))
                            .font_weight(FontWeight::MEDIUM)
                            .child("FOLDERS"),
                    ),
            )
            .child(
                fl_button_with_icon(
                    "drawer-btn-new-folder",
                    Icon::Plus,
                    "New",
                    None,
                    ButtonVariant::Ghost,
                    theme,
                )
                .h(px(44.0))
                .my(px(-4.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_mobile_drawer(false, cx);
                    this.open_new_folder_dialog(cx);
                })),
            );

        let mut section = div().flex().flex_col().pb(px(8.0)).child(header);
        if collapsed {
            return Some(section.into_any_element());
        }
        let rows = self.custom_folder_rows();
        for (idx, row) in rows.iter().enumerate() {
            section = section.child(self.render_drawer_folder_row(idx, &rows, row, theme, cx));
        }
        Some(section.into_any_element())
    }

    fn render_drawer_folder_row(
        &self,
        idx: usize,
        rows: &[folders::FolderRow],
        row: &folders::FolderRow,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover_bg = theme.hover;
        let pressed_bg = theme.pressed;
        let mb = &row.mailbox;
        let active = matches!(
            &self.folder_selection,
            FolderSelection::Custom { account_id, mailbox_name }
                if *account_id == mb.account_id && *mailbox_name == mb.name
        );
        let unread = self
            .store
            .custom_folder_unread_count(&mb.account_id, &mb.name);
        let indent = (row.depth.min(4) as f32) * NEST_INDENT;
        let (open_acc, open_name) = (mb.account_id.clone(), mb.name.clone());

        // The same slot with or without a toggle keeps the names aligned.
        let toggle: AnyElement = if row.has_children {
            let (acc, name) = (mb.account_id.clone(), mb.name.clone());
            div()
                .id(SharedString::from(format!("drawer-folder-toggle-{idx}")))
                .w(px(TOGGLE_WIDTH))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_folder_collapsed(acc.clone(), name.clone(), cx);
                }))
                .child(fl_icon(
                    if row.collapsed {
                        Icon::ChevronRight
                    } else {
                        Icon::ChevronDown
                    },
                    theme.sf(13.0),
                    theme.mute,
                ))
                .into_any_element()
        } else {
            div().w(px(TOGGLE_WIDTH)).flex_shrink_0().into_any_element()
        };

        div()
            .id(SharedString::from(format!("drawer-folder-custom-{idx}")))
            .h(theme.sp(DRAWER_ROW_HEIGHT))
            .pr(px(16.0))
            .bg(if active {
                theme.selected
            } else {
                gpui::transparent_black()
            })
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .cursor_pointer()
            .when(!active, |r| {
                r.hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(pressed_bg))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_mobile_drawer(false, cx);
                this.selected_thread_id = None;
                this.select_custom_folder(open_acc.clone(), open_name.clone(), cx);
            }))
            .child(
                div()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().w(px(3.0)).h_full().flex_shrink_0().bg(if active {
                        theme.sig
                    } else {
                        gpui::transparent_black()
                    }))
                    .child(div().w(px(indent)).flex_shrink_0())
                    .child(toggle)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(if active { theme.ink } else { theme.mute })
                            .text_size(theme.sz(14.0))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .child(self.folder_row_label(rows, row)),
                    ),
            )
            .when(unread > 0, |r| {
                r.child(
                    div()
                        .flex_shrink_0()
                        .text_color(if active { theme.ink } else { theme.mute })
                        .text_size(theme.sz(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(unread.to_string()),
                )
            })
            .into_any_element()
    }
}
