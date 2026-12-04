//! The folder rail's data and folder management: which standard mailboxes to list,
//! the collapsible tree of user folders, and creating, renaming and deleting folders.

use super::*;
use mail_core::imap_smtp::{
    create_mailbox, delete_mailbox, join_mailbox_path, rename_mailbox, validate_folder_name,
};

/// A user folder as the rail lists it.
pub(super) struct FolderRow {
    pub mailbox: MailboxInfo,
    pub depth: usize,
    pub has_children: bool,
    pub collapsed: bool,
}

enum FolderJob {
    Create { path: String },
    Rename { from: String, to: String },
    Delete { path: String },
}

/// The server paths above `name`, nearest last: "a/b/c" gives "a" and "a/b".
fn ancestors<'a>(name: &'a str, delimiter: &str) -> Vec<&'a str> {
    if delimiter.is_empty() {
        return Vec::new();
    }
    name.match_indices(delimiter).map(|(i, _)| &name[..i]).collect()
}

impl MailApp {
    /// The standard mailboxes the rail lists: the ones the account (or, in the
    /// unified view, any account) has, or has cached mail for, plus whichever is open.
    /// Inbox and Flagged always show; everything else (Notes, Outbox, Important…)
    /// only appears where it is used.
    pub(super) fn rail_roles(&self) -> Vec<FolderRole> {
        let scoped = self.active_account.as_deref();
        FolderRole::SIDEBAR_ROLES
            .into_iter()
            .filter(|&role| {
                matches!(role, FolderRole::Inbox | FolderRole::Flagged)
                    || self.folder_selection == FolderSelection::Role(role)
                    || self.store.mailboxes.iter().any(|m| {
                        m.role == Some(role) && scoped.is_none_or(|a| a == m.account_id)
                    })
                    || self.local_role_has_items(role)
                    || self.store.threads.iter().any(|t| {
                        scoped.is_none_or(|a| a == t.account_id) && t.in_folder(role)
                    })
            })
            .collect()
    }

    /// User folders in tree order, minus the ones inside a collapsed folder. Special-use
    /// mailboxes (Spam, Junk, Starred, …) have a role and sit in the mailbox list.
    /// Exchange's sync-issue tree is not mail and stays hidden.
    pub(super) fn custom_folder_rows(&self) -> Vec<FolderRow> {
        let all: Vec<&MailboxInfo> = self
            .store
            .mailboxes
            .iter()
            .filter(|m| {
                (m.role.is_none() || m.role == Some(FolderRole::Custom))
                    && !FolderRole::is_hidden_mailbox(&m.name, m.delimiter.as_deref())
                    && self
                        .active_account
                        .as_deref()
                        .is_none_or(|a| a == m.account_id)
            })
            .collect();
        let mut rows = Vec::new();
        for mb in &all {
            let delim = mb.delimiter.as_deref().filter(|d| !d.is_empty()).unwrap_or("/");
            let hidden = ancestors(&mb.name, delim).into_iter().any(|a| {
                self.collapsed_folders
                    .contains(&(mb.account_id.clone(), a.to_string()))
            });
            if hidden {
                continue;
            }
            let prefix = format!("{}{delim}", mb.name);
            let has_children = all
                .iter()
                .any(|o| o.account_id == mb.account_id && o.name.starts_with(&prefix));
            rows.push(FolderRow {
                mailbox: (*mb).clone(),
                depth: mb.depth(),
                has_children,
                collapsed: self
                    .collapsed_folders
                    .contains(&(mb.account_id.clone(), mb.name.clone())),
            });
        }
        rows
    }

    /// A folder's name in the rail. The same name in two accounts (the unified
    /// view) would be two identical rows, so those say whose they are.
    pub(super) fn folder_row_label(&self, rows: &[FolderRow], row: &FolderRow) -> String {
        let mb = &row.mailbox;
        let leaf = mb.leaf_name();
        let ambiguous = rows.iter().filter(|other| other.mailbox.leaf_name() == leaf).count() > 1;
        if !ambiguous {
            return leaf.to_string();
        }
        let tag = self
            .store
            .accounts
            .iter()
            .find(|a| a.id == mb.account_id)
            .map(|a| {
                if a.label.trim().is_empty() {
                    a.email.clone()
                } else {
                    a.label.clone()
                }
            })
            .unwrap_or_else(|| mb.account_id.clone());
        format!("{leaf} · {tag}")
    }

    pub(super) fn toggle_folder_collapsed(&mut self, account_id: String, mailbox: String, cx: &mut Context<Self>) {
        let key = (account_id, mailbox);
        if !self.collapsed_folders.remove(&key) {
            self.collapsed_folders.insert(key);
        }
        cx.notify();
    }

    fn account_delimiter(&self, account_id: &str) -> Option<String> {
        self.store
            .mailboxes
            .iter()
            .filter(|m| m.account_id == account_id)
            .find_map(|m| m.delimiter.clone().filter(|d| !d.is_empty()))
    }

    fn mailbox_exists(&self, account_id: &str, path: &str) -> bool {
        self.store
            .mailboxes
            .iter()
            .any(|m| m.account_id == account_id && m.name.eq_ignore_ascii_case(path))
    }

    /// Opens the folder dialog. `account_id` is the account the folder is in (or, for
    /// a new top-level folder, the one it is created in, changeable in the dialog).
    pub(super) fn open_folder_dialog(
        &mut self,
        kind: FolderDialogKind,
        account_id: String,
        cx: &mut Context<Self>,
    ) {
        // Its change is written to the cache over a connection of its own, which
        // must not open (and migrate) the cache before startup has.
        if !self.cache.is_ready() {
            return;
        }
        self.folder_name.clear();
        if let FolderDialogKind::Rename { mailbox } = &kind {
            let delim = self.account_delimiter(&account_id).unwrap_or_else(|| "/".to_string());
            let leaf = mailbox.rsplit(delim.as_str()).next().unwrap_or(mailbox);
            self.folder_name.set_text(leaf.to_string());
        }
        self.active_input = if matches!(kind, FolderDialogKind::Delete { .. }) {
            ActiveInput::None
        } else {
            ActiveInput::FolderName
        };
        self.folder_dialog = Some(FolderDialog {
            kind,
            account_id,
            error: None,
        });
        cx.notify();
    }

    /// "New folder" from the rail: in the open account, else the first one.
    pub(super) fn open_new_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let account = self
            .active_account
            .clone()
            .or_else(|| self.store.accounts.first().map(|a| a.id.clone()));
        if let Some(account) = account {
            self.open_folder_dialog(FolderDialogKind::Create { parent: None }, account, cx);
        }
    }

    pub(super) fn close_folder_dialog(&mut self, cx: &mut Context<Self>) {
        if self.folder_busy {
            return;
        }
        if self.folder_dialog.take().is_some() {
            self.folder_name.clear();
            self.active_input = ActiveInput::None;
            cx.notify();
        }
    }

    fn folder_dialog_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.folder_dialog {
            dialog.error = Some(message.into());
        }
        cx.notify();
    }

    pub(super) fn submit_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.folder_dialog.clone() else {
            return;
        };
        if self.folder_busy {
            return;
        }
        let delimiter = self.account_delimiter(&dialog.account_id);
        let job = match &dialog.kind {
            FolderDialogKind::Create { parent } => {
                let leaf = match validate_folder_name(self.folder_name.as_str(), delimiter.as_deref()) {
                    Ok(leaf) => leaf,
                    Err(msg) => return self.folder_dialog_error(msg, cx),
                };
                let path = join_mailbox_path(parent.as_deref(), &leaf, delimiter.as_deref());
                if self.mailbox_exists(&dialog.account_id, &path) {
                    return self.folder_dialog_error(format!("\u{201c}{leaf}\u{201d} already exists"), cx);
                }
                FolderJob::Create { path }
            }
            FolderDialogKind::Rename { mailbox } => {
                let leaf = match validate_folder_name(self.folder_name.as_str(), delimiter.as_deref()) {
                    Ok(leaf) => leaf,
                    Err(msg) => return self.folder_dialog_error(msg, cx),
                };
                let delim = delimiter.clone().unwrap_or_else(|| "/".to_string());
                let parent = mailbox.rsplit_once(delim.as_str()).map(|(p, _)| p.to_string());
                let to = join_mailbox_path(parent.as_deref(), &leaf, delimiter.as_deref());
                if to == *mailbox {
                    return self.close_folder_dialog(cx);
                }
                if self.mailbox_exists(&dialog.account_id, &to) {
                    return self.folder_dialog_error(format!("\u{201c}{leaf}\u{201d} already exists"), cx);
                }
                FolderJob::Rename {
                    from: mailbox.clone(),
                    to,
                }
            }
            FolderDialogKind::Delete { mailbox } => FolderJob::Delete { path: mailbox.clone() },
        };
        self.run_folder_job(dialog, delimiter, job, cx);
    }

    fn run_folder_job(
        &mut self,
        dialog: FolderDialog,
        delimiter: Option<String>,
        job: FolderJob,
        cx: &mut Context<Self>,
    ) {
        let account_id = dialog.account_id.clone();
        if self.demo_mode {
            self.apply_folder_job(&account_id, delimiter.as_deref(), &job, cx);
            return;
        }
        let Some(cfg) = self.config.accounts.iter().find(|a| a.id == account_id).cloned() else {
            return self.folder_dialog_error("That account is not set up", cx);
        };
        self.folder_busy = true;
        if let Some(d) = &mut self.folder_dialog {
            d.error = None;
        }
        let task_delim = delimiter.clone();
        let task_account = account_id.clone();
        let task_job = match &job {
            FolderJob::Create { path } => FolderJob::Create { path: path.clone() },
            FolderJob::Rename { from, to } => FolderJob::Rename {
                from: from.clone(),
                to: to.clone(),
            },
            FolderJob::Delete { path } => FolderJob::Delete { path: path.clone() },
        };
        let work = run_blocking("folder-op", move || -> Result<(), String> {
            let secret = oauth::load_session_secret(&cfg).map_err(|e| e.to_string())?;
            let fail = |e: anyhow::Error| format!("{e:#}");
            let mut db = MailDb::open_default().map_err(fail)?;
            match &task_job {
                FolderJob::Create { path } => {
                    create_mailbox(&cfg, &secret, path).map_err(fail)?;
                    db.add_mailbox(&MailboxInfo {
                        account_id: task_account.clone(),
                        name: path.clone(),
                        delimiter: task_delim.clone(),
                        role: None,
                        unread_count: 0,
                    })
                    .map_err(fail)
                }
                FolderJob::Rename { from, to } => {
                    rename_mailbox(&cfg, &secret, from, to).map_err(fail)?;
                    db.rename_mailbox(&task_account, from, to, task_delim.as_deref())
                        .map_err(fail)
                }
                FolderJob::Delete { path } => {
                    delete_mailbox(&cfg, &secret, path).map_err(fail)?;
                    db.remove_mailbox(&task_account, path, task_delim.as_deref())
                        .map_err(fail)
                }
            }
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = work.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.folder_busy = false;
                match result {
                    Ok(()) => {
                        app.reload_store_from_db(cx);
                        app.apply_folder_job(&account_id, delimiter.as_deref(), &job, cx);
                    }
                    Err(err) => app.folder_dialog_error(err, cx),
                }
            });
        })
        .detach();
    }

    /// What a folder change does to the app once the server and cache have it (or, in
    /// the sample inbox, instead of them): the rail, the open folder, the dialog.
    fn apply_folder_job(
        &mut self,
        account_id: &str,
        delimiter: Option<&str>,
        job: &FolderJob,
        cx: &mut Context<Self>,
    ) {
        let delim = delimiter.filter(|d| !d.is_empty()).unwrap_or("/");
        let family = |name: &str, other: &str| other == name || other.starts_with(&format!("{name}{delim}"));
        let leaf_of = |name: &str| name.rsplit(delim).next().unwrap_or(name).to_string();
        let open_mailbox = match &self.folder_selection {
            FolderSelection::Custom {
                account_id: a,
                mailbox_name,
            } if a == account_id => Some(mailbox_name.clone()),
            _ => None,
        };
        match job {
            FolderJob::Create { path } => {
                if self.demo_mode {
                    self.store.mailboxes.push(MailboxInfo {
                        account_id: account_id.to_string(),
                        name: path.clone(),
                        delimiter: Some(delim.to_string()),
                        role: None,
                        unread_count: 0,
                    });
                    self.store.mailboxes.sort_by(|a, b| {
                        (a.account_id.as_str(), a.name.as_str()).cmp(&(b.account_id.as_str(), b.name.as_str()))
                    });
                }
                self.close_folder_dialog(cx);
                self.set_status(format!("Created folder \u{201c}{}\u{201d}", leaf_of(path)));
                self.select_custom_folder(account_id.to_string(), path.clone(), cx);
            }
            FolderJob::Rename { from, to } => {
                if self.demo_mode {
                    for mb in &mut self.store.mailboxes {
                        if mb.account_id == account_id && family(from, &mb.name) {
                            mb.name = format!("{to}{}", &mb.name[from.len()..]);
                        }
                    }
                }
                self.collapsed_folders = std::mem::take(&mut self.collapsed_folders)
                    .into_iter()
                    .map(|(a, name)| {
                        if a == account_id && family(from, &name) {
                            (a, format!("{to}{}", &name[from.len()..]))
                        } else {
                            (a, name)
                        }
                    })
                    .collect();
                if let Some(open) = open_mailbox.filter(|m| family(from, m)) {
                    self.folder_selection = FolderSelection::Custom {
                        account_id: account_id.to_string(),
                        mailbox_name: format!("{to}{}", &open[from.len()..]),
                    };
                }
                self.close_folder_dialog(cx);
                self.set_status(format!("Renamed to \u{201c}{}\u{201d}", leaf_of(to)));
                self.ensure_valid_selection(cx);
            }
            FolderJob::Delete { path } => {
                if self.demo_mode {
                    self.store
                        .mailboxes
                        .retain(|mb| !(mb.account_id == account_id && family(path, &mb.name)));
                    self.store.threads.retain(|t| {
                        !(t.account_id == account_id
                            && t.imap_mailbox.as_deref().is_some_and(|m| family(path, m)))
                    });
                }
                self.collapsed_folders
                    .retain(|(a, name)| !(a == account_id && family(path, name)));
                if open_mailbox.is_some_and(|m| family(path, &m)) {
                    self.folder_selection = FolderSelection::Role(FolderRole::Inbox);
                    self.search_scope_changed(cx);
                }
                self.close_folder_dialog(cx);
                self.set_status(format!("Deleted folder \u{201c}{}\u{201d}", leaf_of(path)));
                self.ensure_valid_selection(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_folder_dialog(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(dialog) = &self.folder_dialog else {
            return div().into_any_element();
        };
        let delim = self
            .account_delimiter(&dialog.account_id)
            .unwrap_or_else(|| "/".to_string());
        let leaf_of = |name: &str| name.rsplit(delim.as_str()).next().unwrap_or(name).to_string();
        let busy = self.folder_busy;
        let (title, confirm, danger) = match &dialog.kind {
            FolderDialogKind::Create { parent: Some(p) } => {
                (format!("New folder in \u{201c}{}\u{201d}", leaf_of(p)), "Create", false)
            }
            FolderDialogKind::Create { parent: None } => ("New folder".to_string(), "Create", false),
            FolderDialogKind::Rename { mailbox } => {
                (format!("Rename \u{201c}{}\u{201d}", leaf_of(mailbox)), "Rename", false)
            }
            FolderDialogKind::Delete { mailbox } => {
                (format!("Delete \u{201c}{}\u{201d}?", leaf_of(mailbox)), "Delete folder", true)
            }
        };

        let mut body = div().px(px(20.0)).pt(px(20.0)).pb(px(8.0)).flex().flex_col().gap(px(12.0));
        body = body.child(
            div()
                .text_color(theme.ink)
                .text_size(theme.sz(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );

        match &dialog.kind {
            FolderDialogKind::Delete { mailbox } => {
                let prefix = format!("{mailbox}{delim}");
                let nested = self
                    .store
                    .mailboxes
                    .iter()
                    .filter(|m| m.account_id == dialog.account_id && m.name.starts_with(&prefix))
                    .count();
                let mut detail = "The folder and every message in it will be removed from the server. This can't be undone.".to_string();
                if nested > 0 {
                    detail = format!(
                        "The folder, its {nested} sub-folder{}, and every message in them will be removed from the server. This can't be undone.",
                        if nested == 1 { "" } else { "s" }
                    );
                }
                body = body.child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(14.0))
                        .line_height(theme.sz(20.0))
                        .child(detail),
                );
            }
            kind => {
                let creating_top = matches!(kind, FolderDialogKind::Create { parent: None });
                if creating_top && self.store.accounts.len() > 1 {
                    let mut chips = div().flex().flex_row().flex_wrap().gap(px(6.0));
                    for acc in &self.store.accounts {
                        let id = acc.id.clone();
                        let active = acc.id == dialog.account_id;
                        chips = chips.child(
                            fl_button(
                                SharedString::from(format!("folder-acc-{}", acc.id)),
                                acc.label.clone(),
                                None,
                                if active { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                                theme,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(d) = &mut this.folder_dialog {
                                    d.account_id = id.clone();
                                }
                                cx.notify();
                            })),
                        );
                    }
                    body = body.child(chips);
                }
                let focused = self.active_input == ActiveInput::FolderName;
                body = body.child(
                    div()
                        .id("folder-name-field")
                        .h(theme.sp(38.0))
                        .px(px(12.0))
                        .bg(theme.bg)
                        .border_1()
                        .fl_field_edge(
                            FieldState::focused(focused).error(dialog.error.is_some()),
                            theme,
                        )
                        .flex()
                        .items_center()
                        .editor_pointer(ActiveInput::FolderName, cx)
                        .context_menu(ContextTarget::Input(ActiveInput::FolderName), cx)
                        .child(self.folder_name.render_content(
                            "Folder name",
                            focused,
                            false,
                            false,
                            14.0,
                            20.0,
                            theme,
                        )),
                );
            }
        }
        if let Some(error) = &dialog.error {
            body = body.child(
                div()
                    .text_color(theme.danger)
                    .text_size(theme.sz(13.0))
                    .child(error.clone()),
            );
        }

        fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 440.0))
            .flex()
            .flex_col()
            .child(body)
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(8.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        fl_button("btn-folder-cancel", "Cancel", None, ButtonVariant::Secondary, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.close_folder_dialog(cx))),
                    )
                    .child(
                        fl_button(
                            "btn-folder-confirm",
                            if busy { "Working…" } else { confirm },
                            None,
                            if danger { ButtonVariant::Danger } else { ButtonVariant::Primary },
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.submit_folder_dialog(cx))),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::ancestors;

    #[test]
    fn ancestors_are_the_paths_above_a_folder() {
        assert_eq!(ancestors("a/b/c", "/"), vec!["a", "a/b"]);
        assert_eq!(ancestors("Work.Alpha", "."), vec!["Work"]);
        assert!(ancestors("Top", "/").is_empty());
        assert!(ancestors("a/b", "").is_empty());
    }
}
