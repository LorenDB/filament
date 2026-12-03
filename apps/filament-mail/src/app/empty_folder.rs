//! Deleting for good: emptying Trash or Junk, and deleting several chosen
//! conversations from Trash. Both ask first ("Permanently delete N conversations?"),
//! remove the messages from the cache at once, and tell the server through the
//! account's queue of changes (`ImapCommand::Delete`, or `ImapCommand::EmptyMailbox`
//! for a whole folder, which also clears messages the cache never downloaded).

use super::*;

/// What a "permanently delete" confirmation is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PurgeRequest {
    /// Conversations chosen in the Trash folder.
    Threads(Vec<String>),
    /// Everything in Trash or Junk, for `account` or (`None`) every account.
    Folder {
        role: FolderRole,
        account: Option<String>,
        count: usize,
    },
}

/// The role of a folder that "Empty" applies to: Trash and Junk.
pub(super) fn emptiable_role(sel: &FolderSelection) -> Option<FolderRole> {
    match sel {
        FolderSelection::Role(role @ (FolderRole::Trash | FolderRole::Junk)) => Some(*role),
        _ => None,
    }
}

fn plural(n: usize) -> String {
    format!("{n} conversation{}", if n == 1 { "" } else { "s" })
}

impl PurgeRequest {
    fn title(&self, all_accounts: bool) -> String {
        match self {
            Self::Threads(_) => "Delete permanently?".to_string(),
            Self::Folder { role, .. } if all_accounts => {
                format!("Empty {} on every account?", role.display_name())
            }
            Self::Folder { role, .. } => format!("Empty {}?", role.display_name()),
        }
    }

    fn detail(&self) -> String {
        match self {
            Self::Threads(ids) => {
                format!("Permanently delete {}? This can't be undone.", plural(ids.len()))
            }
            Self::Folder { role, count, .. } => format!(
                "Permanently delete {} in {}? This can't be undone.",
                plural(*count),
                role.display_name(),
            ),
        }
    }

    fn confirm_label(&self) -> String {
        match self {
            Self::Threads(_) => "Delete permanently".to_string(),
            Self::Folder { role, .. } => format!("Empty {}", role.display_name()),
        }
    }
}

impl MailApp {
    /// Asks before deleting `ids`, which are all in the Trash folder, for good.
    pub(super) fn request_permanent_delete(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        self.pending_purge = Some(PurgeRequest::Threads(ids));
        self.active_input = ActiveInput::None;
        self.close_context_menu(cx);
        cx.notify();
    }

    /// Asks before emptying Trash or Junk, for the open account or every account.
    pub(super) fn request_empty_folder(&mut self, role: FolderRole, cx: &mut Context<Self>) {
        let account = self.active_account.clone();
        let count = self.store.count_threads_in(role, account.as_deref());
        if count == 0 {
            self.set_status(format!("{} is already empty", role.display_name()));
            cx.notify();
            return;
        }
        self.pending_purge = Some(PurgeRequest::Folder { role, account, count });
        self.active_input = ActiveInput::None;
        self.close_context_menu(cx);
        cx.notify();
    }

    pub(super) fn confirm_purge(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.pending_purge.take() else {
            return;
        };
        match request {
            PurgeRequest::Threads(ids) => self.purge_threads(&ids, cx),
            PurgeRequest::Folder { role, account, .. } => self.empty_folder_now(role, account, cx),
        }
        cx.notify();
    }

    /// Deletes conversations of the Trash folder for good.
    fn purge_threads(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let source = FolderSelection::Role(FolderRole::Trash);
        let mut count = 0;
        for id in ids {
            if self.store.delete_thread(id, &source) {
                count += 1;
                if !self.demo_mode {
                    self.persist_and_push_move(id, &source, FolderRole::Trash, true);
                }
            }
        }
        self.clear_multi(cx);
        if count > 0 {
            self.set_status(format!("Deleted {} permanently", plural(count)));
        }
        self.ensure_valid_selection(cx);
    }

    /// Empties Trash or Junk: the cache first, then the server's Trash (or Junk)
    /// folder of each account (all of them when `account` is `None`). Only mailboxes
    /// the account list gives that role are ever sent: never one named by a
    /// message's own record, which lags behind a move. An account with no such
    /// folder is emptied in the cache only, and says so. A sample inbox only loses
    /// its local messages.
    fn empty_folder_now(&mut self, role: FolderRole, account: Option<String>, cx: &mut Context<Self>) {
        // A delete still waiting out its Undo must reach the server first, so that
        // the message is in Trash when the mailbox is emptied.
        self.flush_held_moves();
        let targets = self.store.empty_targets(role, account.as_deref());
        let missing = self.store.accounts_without_folder(role, account.as_deref());
        let in_scope: Vec<String> = self
            .store
            .accounts
            .iter()
            .map(|a| a.id.clone())
            .filter(|id| account.as_deref().is_none_or(|a| a == id))
            .collect();
        let removed = self.store.empty_role(role, account.as_deref());
        if !self.demo_mode {
            for account_id in &in_scope {
                if let Some(db) = self.db.as_mut()
                    && let Err(err) = db.empty_local_role(account_id, role)
                {
                    self.set_error(format!("Couldn't clear the cached {}: {err:#}", role.display_name()));
                }
            }
            for (account_id, mailbox) in targets {
                // Checked again at the point of no return.
                let is_role_folder = mail_core::empty_folder::is_emptiable_mailbox(&mailbox)
                    && self
                        .store
                        .mailboxes
                        .iter()
                        .any(|m| m.account_id == account_id && m.name == mailbox && m.role == Some(role));
                if is_role_folder {
                    self.submit_imap(&account_id, ImapCommand::EmptyMailbox { mailbox });
                }
            }
        }
        let mut text = format!("Emptied {} ({} deleted)", role.display_name(), plural(removed));
        if !self.demo_mode {
            for account_id in missing {
                let label = self
                    .store
                    .account_by_id(&account_id)
                    .map(|a| a.label.clone())
                    .unwrap_or(account_id);
                text.push_str(&format!(
                    ". Couldn't find the {} folder on the server for {label}",
                    role.display_name()
                ));
            }
        }
        self.set_status(text);
        self.ensure_valid_selection(cx);
    }

    /// The strip above Trash's or Junk's list: how much is in it, and Empty.
    pub(super) fn render_empty_folder_bar(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let role = emptiable_role(&self.folder_selection)?;
        let count = self.store.count_threads_in(role, self.active_account.as_deref());
        if count == 0 || self.selection_bar_visible() {
            return None;
        }
        Some(
            div()
                .id("empty-folder-bar")
                .w_full()
                .flex_shrink_0()
                .px(px(14.0))
                .py(px(4.0))
                .min_h(theme.target(36.0))
                .border_b_1()
                .border_color(theme.line)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .min_w_0()
                        .text_color(theme.mute)
                        .text_size(theme.sz(12.0))
                        .child(format!("{} in {}", plural(count), role.display_name())),
                )
                .child(
                    fl_button(
                        "btn-empty-folder",
                        format!("Empty {}", role.display_name()),
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .h(theme.target(28.0))
                    .flex_shrink_0()
                    .on_click(cx.listener(move |this, _, _, cx| this.request_empty_folder(role, cx))),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_purge_confirm(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let request = self.pending_purge.clone().unwrap_or(PurgeRequest::Threads(Vec::new()));
        let every_account = self.active_account.is_none() && self.store.accounts.len() > 1;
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
                            .child(request.title(every_account)),
                    )
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(14.0))
                            .line_height(theme.sz(20.0))
                            .child(request.detail()),
                    ),
            )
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
                            "btn-purge-cancel",
                            "Cancel",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .h(theme.target(32.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_purge = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        fl_button(
                            "btn-purge-confirm",
                            request.confirm_label(),
                            None,
                            ButtonVariant::Danger,
                            theme,
                        )
                        .h(theme.target(32.0))
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_purge(cx))),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_trash_and_junk_can_be_emptied() {
        assert_eq!(
            emptiable_role(&FolderSelection::Role(FolderRole::Trash)),
            Some(FolderRole::Trash)
        );
        assert_eq!(
            emptiable_role(&FolderSelection::Role(FolderRole::Junk)),
            Some(FolderRole::Junk)
        );
        assert_eq!(emptiable_role(&FolderSelection::Role(FolderRole::Inbox)), None);
        assert_eq!(
            emptiable_role(&FolderSelection::Custom {
                account_id: "a".into(),
                mailbox_name: "Trash".into()
            }),
            None
        );
    }

    #[test]
    fn confirmations_name_the_count_and_the_folder() {
        let trash = PurgeRequest::Folder {
            role: FolderRole::Trash,
            account: None,
            count: 12,
        };
        assert_eq!(trash.title(false), "Empty Trash?");
        assert_eq!(trash.title(true), "Empty Trash on every account?");
        assert_eq!(
            trash.detail(),
            "Permanently delete 12 conversations in Trash? This can't be undone."
        );
        assert_eq!(trash.confirm_label(), "Empty Trash");
        let junk = PurgeRequest::Folder {
            role: FolderRole::Junk,
            account: Some("a".into()),
            count: 1,
        };
        assert!(junk.detail().starts_with("Permanently delete 1 conversation in Junk?"));
        let some = PurgeRequest::Threads(vec!["a".into(), "b".into(), "c".into()]);
        assert_eq!(
            some.detail(),
            "Permanently delete 3 conversations? This can't be undone."
        );
    }
}
