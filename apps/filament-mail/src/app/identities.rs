//! Sending from aliases ("identities", `mail_core::identity`): which of its
//! account's addresses the composer sends from, the From menu that changes it (and
//! the account with it), replies that start from the address the mail was sent to,
//! and the "Addresses you send from" list in Settings → Accounts.
//!
//! The composer's address is kept as `ComposeSender::email`: empty for the
//! account's own address, else the alias as configured. Replies keep it the same
//! way (`ReplyCompose::from`), and a draft keeps it as its From.

use super::*;
use filament_ui::fl_error_mark;
use mail_core::Identity;
use mail_core::identity::{
    reply_identity, reply_message, same_address, signature_block, swap_signature, validate_identity,
};

/// Which of its account's addresses the composer sends from.
#[derive(Default)]
pub(super) struct ComposeSender {
    /// The alias chosen; empty for the account's own address.
    pub email: String,
    /// What ends the message after the place a signature goes (the quote or the
    /// forwarded message; `""` for the end), so changing to an address with a
    /// signature can add one where there was none. `None` when not known (a
    /// reopened draft).
    pub tail: Option<String>,
    /// Where the From button was drawn, to open its menu from the keyboard there.
    pub button: Rc<Cell<Option<Bounds<Pixels>>>>,
}

/// One entry of the From menu: an address of one of the accounts.
pub(super) struct FromChoice {
    pub account_id: String,
    pub account_label: String,
    pub identity: Identity,
}

/// A field of the alias form in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IdentityField {
    Email,
    Name,
    ReplyTo,
    Signature,
}

impl IdentityField {
    const ORDER: [Self; 4] = [Self::Email, Self::Name, Self::ReplyTo, Self::Signature];

    fn label(self) -> &'static str {
        match self {
            Self::Email => "Address",
            Self::Name => "Name",
            Self::ReplyTo => "Reply-To",
            Self::Signature => "Signature",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Email => "alias@example.com",
            Self::Name => "Empty: the account\u{2019}s name",
            Self::ReplyTo => "Optional: where replies should go",
            Self::Signature => "Optional: ends mail from this address",
        }
    }
}

/// The alias being added or edited in Settings.
pub(super) struct IdentityEditor {
    /// The account, and the alias's place in its list (`None` while adding one).
    pub editing: Option<(String, Option<usize>)>,
    email: TextBuffer,
    name: TextBuffer,
    reply_to: TextBuffer,
    signature: TextBuffer,
    error: Option<String>,
}

impl Default for IdentityEditor {
    fn default() -> Self {
        Self {
            editing: None,
            email: TextBuffer::new(),
            name: TextBuffer::new(),
            reply_to: TextBuffer::new(),
            signature: TextBuffer::new(),
            error: None,
        }
    }
}

impl IdentityEditor {
    pub(super) fn buffer(&self, field: IdentityField) -> &TextBuffer {
        match field {
            IdentityField::Email => &self.email,
            IdentityField::Name => &self.name,
            IdentityField::ReplyTo => &self.reply_to,
            IdentityField::Signature => &self.signature,
        }
    }

    pub(super) fn buffer_mut(&mut self, field: IdentityField) -> &mut TextBuffer {
        match field {
            IdentityField::Email => &mut self.email,
            IdentityField::Name => &mut self.name,
            IdentityField::ReplyTo => &mut self.reply_to,
            IdentityField::Signature => &mut self.signature,
        }
    }

    /// After an edit in the form: what was wrong is shown again only on the next Save.
    pub(super) fn clear_error(&mut self) {
        self.error = None;
    }

    fn identity(&self) -> Identity {
        let text = |b: &TextBuffer| Some(b.as_str().to_string());
        Identity {
            email: self.email.as_str().to_string(),
            name: text(&self.name),
            signature: text(&self.signature),
            reply_to: text(&self.reply_to),
        }
    }
}

/// Where the caret goes when the signature changes from `range` to `new_len` bytes.
fn shifted(pos: usize, range: &std::ops::Range<usize>, new_len: usize) -> usize {
    if pos <= range.start {
        pos
    } else if pos >= range.end {
        pos - (range.end - range.start) + new_len
    } else {
        range.start + new_len
    }
}

/// `suffix` (a reply's signature and quote) without its leading signature block.
pub(super) fn tail_after_signature(suffix: &str, signature: Option<&str>) -> String {
    signature
        .and_then(|sig| suffix.strip_prefix(&format!("\n\n{sig}")))
        .unwrap_or(suffix)
        .to_string()
}

impl MailApp {
    // ---- which addresses there are ------------------------------------------------

    /// Every address `account_id` sends from, its own first, as each goes out: from
    /// Settings, or for the sample inbox's accounts (not in Settings), from the store.
    pub(super) fn sending_identities(&self, account_id: &str) -> Vec<Identity> {
        if let Some(cfg) = self.config.accounts.iter().find(|a| a.id == account_id) {
            return cfg.sending_identities();
        }
        let Some(acc) = self.store.account_by_id(account_id) else {
            return Vec::new();
        };
        std::iter::once(Identity::new(acc.email.clone()))
            .chain(acc.identities.iter().cloned())
            .collect()
    }

    /// Every address of every account, in account order: the From menu.
    pub(super) fn sender_choices(&self) -> Vec<FromChoice> {
        self.store
            .accounts
            .iter()
            .flat_map(|acc| {
                self.sending_identities(&acc.id)
                    .into_iter()
                    .map(move |identity| FromChoice {
                        account_id: acc.id.clone(),
                        account_label: acc.label.clone(),
                        identity,
                    })
            })
            .collect()
    }

    /// `email` as the composer keeps it: empty for the account's own address (or one
    /// it doesn't send from), else the alias as configured.
    pub(super) fn canonical_from(&self, account_id: &str, email: &str) -> String {
        let all = self.sending_identities(account_id);
        match all.iter().position(|i| i.is(email)) {
            Some(idx) if idx > 0 => all[idx].email.clone(),
            _ => String::new(),
        }
    }

    /// The address `email` of `account_id` as it goes out; the account's own when
    /// `email` is empty or no longer one of its addresses.
    pub(super) fn sender_identity(&self, account_id: &str, email: &str) -> Option<Identity> {
        let all = self.sending_identities(account_id);
        let picked = all
            .iter()
            .position(|i| !email.trim().is_empty() && i.is(email))
            .unwrap_or(0);
        all.into_iter().nth(picked)
    }

    /// The composer's From.
    pub(super) fn compose_identity(&self) -> Option<Identity> {
        self.sender_identity(&self.compose_account_id, &self.compose_sender.email)
    }

    /// The signature block ending mail from `from` (one of `account_id`'s addresses,
    /// empty for its own).
    pub(super) fn identity_signature_block(&self, account_id: &str, from: &str) -> Option<String> {
        self.sender_identity(account_id, from)?
            .signature_text()
            .map(signature_block)
    }

    /// The address a reply to `msg` (or a forward of it) goes out from, as the
    /// composer keeps it: the one it was sent to (`mail_core::identity::reply_identity`).
    pub(super) fn reply_from(&self, account_id: &str, msg: Option<&Message>) -> String {
        let mine = self.sending_identities(account_id);
        match msg.and_then(|m| reply_identity(m, &mine)) {
            Some(identity) => self.canonical_from(account_id, &identity.email),
            None => String::new(),
        }
    }

    /// The address a reply to the conversation `thread_id` goes out from.
    pub(super) fn thread_reply_from(&self, thread_id: &str) -> String {
        let Some(thread) = self.store.threads.iter().find(|t| t.id == thread_id) else {
            return String::new();
        };
        let mine = self.store.self_emails(&thread.account_id);
        self.reply_from(&thread.account_id, reply_message(thread, &mine))
    }

    /// The alias the reply box under the open conversation sends from, if it isn't
    /// the account's own address: for its "to …" line.
    pub(super) fn quick_reply_alias(&self, thread_id: &str) -> Option<String> {
        let from = match &self.quick_reply_full {
            Some(full) => full.from.clone(),
            None => self.thread_reply_from(thread_id),
        };
        (!from.is_empty()).then_some(from)
    }

    /// Gives a just-sent message (its local copy, `thread_id`'s newest) the alias it
    /// went out as.
    pub(super) fn stamp_sent_from(&mut self, thread_id: &str, account_id: &str, from: &str) {
        if from.is_empty() {
            return;
        }
        let Some(identity) = self.sender_identity(account_id, from) else {
            return;
        };
        if let Some(msg) = self
            .store
            .threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .and_then(|t| t.messages.last_mut())
        {
            msg.from = identity.address();
        }
    }

    // ---- the composer's From ------------------------------------------------------

    /// Starts a newly opened composer's From: `email` as `canonical_from` keeps it,
    /// and `tail` (see [`ComposeSender::tail`]).
    pub(super) fn begin_compose_sender(&mut self, email: String, tail: Option<String>) {
        self.compose_sender.email = email;
        self.compose_sender.tail = tail;
    }

    /// Changes the composer's From to `email` of `account_id` (which may change the
    /// account: its SMTP server, Sent folder and drafts). The old address's signature,
    /// where it stands unedited, becomes the new one's.
    pub(super) fn set_compose_from(
        &mut self,
        account_id: String,
        email: String,
        cx: &mut Context<Self>,
    ) {
        let old =
            self.identity_signature_block(&self.compose_account_id, &self.compose_sender.email);
        let new = self.identity_signature_block(&account_id, &email);
        let changed = account_id != self.compose_account_id
            || !same_address(&email, &self.compose_sender.email);
        self.compose_account_id = account_id;
        self.compose_sender.email = email;
        if !changed {
            return;
        }
        let body = self.compose_body.buffer.as_str().to_string();
        if let Some((range, text)) = swap_signature(
            &body,
            old.as_deref(),
            new.as_deref(),
            self.compose_sender.tail.as_deref(),
        ) {
            // An expanded reply keeps its signature and quote apart from the typing,
            // to return them to the reply box: change them there too.
            if let Some(suffix) = self.compose_reply_suffix.as_mut()
                && body.ends_with(suffix.as_str())
                && range.start >= body.len() - suffix.len()
            {
                let start = body.len() - suffix.len();
                suffix.replace_range(range.start - start..range.end - start, &text);
            }
            let buffer = &mut self.compose_body.buffer;
            let cursor = shifted(buffer.cursor(), &range, text.len());
            let anchor = shifted(buffer.anchor(), &range, text.len());
            buffer.replace_range_undoable(range, &text, cursor, anchor);
            self.compose_body.reanalyze();
        }
        self.autosave_compose_soon(cx);
        cx.notify();
    }

    /// The From menu's entry `index` (see [`Self::sender_choices`]).
    pub(super) fn choose_compose_from(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(choice) = self.sender_choices().into_iter().nth(index) else {
            return;
        };
        let email = self.canonical_from(&choice.account_id, &choice.identity.email);
        self.set_compose_from(choice.account_id, email, cx);
    }

    /// Whether entry `index` of the From menu is what the composer sends from now.
    pub(super) fn is_compose_from(&self, choice: &FromChoice) -> bool {
        choice.account_id == self.compose_account_id
            && self
                .compose_identity()
                .is_some_and(|current| current.is(&choice.identity.email))
    }

    /// Opens the From menu from the keyboard, under the From button.
    pub(super) fn open_from_menu(&mut self, cx: &mut Context<Self>) {
        if !self.compose_open || self.sender_choices().len() < 2 {
            return;
        }
        let position = match self.compose_sender.button.get() {
            Some(b) => point(b.left(), b.bottom() + px(4.0)),
            None => point(px(24.0), px(96.0)),
        };
        self.open_context_menu(position, ContextTarget::ComposeFrom, cx);
    }

    // ---- Settings: "Addresses you send from" --------------------------------------

    fn begin_identity_edit(
        &mut self,
        account_id: String,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let alias = index.and_then(|i| {
            self.config
                .accounts
                .iter()
                .find(|a| a.id == account_id)?
                .identities
                .get(i)
                .cloned()
        });
        let alias = alias.unwrap_or_default();
        let editor = &mut self.identity_editor;
        editor.email.set_text(alias.email.clone());
        editor.name.set_text(alias.name.clone().unwrap_or_default());
        editor
            .reply_to
            .set_text(alias.reply_to.clone().unwrap_or_default());
        editor
            .signature
            .set_text(alias.signature.clone().unwrap_or_default());
        editor.error = None;
        editor.editing = Some((account_id, index));
        self.active_input = ActiveInput::Identity(IdentityField::Email);
        cx.notify();
    }

    fn cancel_identity_edit(&mut self, cx: &mut Context<Self>) {
        self.identity_editor = IdentityEditor::default();
        if matches!(self.active_input, ActiveInput::Identity(_)) {
            self.active_input = ActiveInput::None;
        }
        cx.notify();
    }

    /// Save in the alias form (or Enter in one of its fields): checks it and keeps it.
    pub(super) fn save_identity_edit(&mut self, cx: &mut Context<Self>) {
        let Some((account_id, index)) = self.identity_editor.editing.clone() else {
            return;
        };
        let Some(account) = self.config.accounts.iter().find(|a| a.id == account_id) else {
            self.cancel_identity_edit(cx);
            return;
        };
        let candidate = self.identity_editor.identity();
        let alias = match validate_identity(&candidate, account, &self.config.accounts, index) {
            Ok(alias) => alias,
            Err(problem) => {
                self.identity_editor.error = Some(problem);
                cx.notify();
                return;
            }
        };
        let shown = alias.email.clone();
        if let Some(acc) = self.config.accounts.iter_mut().find(|a| a.id == account_id) {
            match index.filter(|i| *i < acc.identities.len()) {
                Some(i) => acc.identities[i] = alias,
                None => acc.identities.push(alias),
            }
        }
        self.identities_changed(&account_id, format!("Saved {shown}"));
        self.cancel_identity_edit(cx);
    }

    fn remove_identity(&mut self, account_id: &str, index: usize, cx: &mut Context<Self>) {
        let Some(acc) = self.config.accounts.iter_mut().find(|a| a.id == account_id) else {
            return;
        };
        if index >= acc.identities.len() {
            return;
        }
        let removed = acc.identities.remove(index);
        // The form may hold this alias, or one whose place in the list just moved.
        if self
            .identity_editor
            .editing
            .as_ref()
            .is_some_and(|(acc, _)| acc == account_id)
        {
            self.cancel_identity_edit(cx);
        }
        self.identities_changed(account_id, format!("Removed {}", removed.email));
        cx.notify();
    }

    /// Saves the settings after an alias changed and shows the change in the store, which
    /// tells mail from and to oneself apart.
    fn identities_changed(&mut self, account_id: &str, done: String) {
        let aliases = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .map(|a| a.identities.clone())
            .unwrap_or_default();
        if let Some(acc) = self.store.accounts.iter_mut().find(|a| a.id == account_id) {
            acc.identities = aliases;
        }
        *self.contacts_cache.borrow_mut() = None;
        match self.config.save() {
            Ok(_) => self.set_status(done),
            Err(err) => self.set_error(format!("Addresses changed for this session only: {err:#}")),
        }
    }

    /// Tab and Shift+Tab between the alias form's fields. Returns whether it moved.
    pub(super) fn identity_tab(&mut self, back: bool, cx: &mut Context<Self>) -> bool {
        let ActiveInput::Identity(field) = self.active_input else {
            return false;
        };
        let order: Vec<ActiveInput> = IdentityField::ORDER
            .iter()
            .map(|f| ActiveInput::Identity(*f))
            .collect();
        self.active_input = step_in_order(&order, ActiveInput::Identity(field), !back);
        cx.notify();
        true
    }

    /// The account card's list of the addresses it sends from, with the form to add or
    /// edit an alias under it.
    pub(super) fn render_account_identities(
        &self,
        acc: &AccountConfig,
        mobile: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editing = self
            .identity_editor
            .editing
            .as_ref()
            .filter(|(account, _)| *account == acc.id)
            .map(|(_, index)| *index);
        let row_h = theme.target(36.0);
        let small_button = |id: SharedString, label: &'static str| {
            fl_button(id, label, None, ButtonVariant::Ghost, theme).h(theme.target(28.0))
        };
        let address_row =
            |id: SharedString, title: String, detail: String, actions: Option<AnyElement>| {
                div()
                    .id(id)
                    .min_h(row_h)
                    .py(px(4.0))
                    .flex()
                    .when(mobile, |d| d.flex_col().items_start().gap(px(2.0)))
                    .when(!mobile, |d| d.flex_row().items_center().gap(px(12.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(theme.ink)
                                    .text_size(theme.sz(13.0))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(theme.mute)
                                    .text_size(theme.sz(12.0))
                                    .child(detail),
                            ),
                    )
                    .when_some(actions, |d, actions| d.child(actions))
            };

        let mut list = div()
            .pt(px(8.0))
            .border_t_1()
            .border_color(theme.line.opacity(0.45))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_color(theme.ink)
                    .text_size(theme.sz(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Addresses you send from"),
            )
            .child(
                div()
                    .text_color(theme.mute)
                    .text_size(theme.sz(12.0))
                    .child("A reply goes out from the address the message was sent to. Add aliases your provider lets you send from."),
            );

        let own = acc.primary_identity();
        list = list.child(address_row(
            SharedString::from(format!("ident-{}-own", acc.id)),
            own.from_display(),
            "This account\u{2019}s own address".to_string(),
            None,
        ));
        for (index, alias) in acc.identities.iter().enumerate() {
            let sent = acc
                .sending_identity(&alias.email)
                .unwrap_or_else(|| alias.clone());
            let mut detail: Vec<String> = Vec::new();
            if alias.sender_name().is_none() {
                detail.push("the account\u{2019}s name".to_string());
            }
            if let Some(reply_to) = alias.reply_to_text() {
                detail.push(format!("replies to {reply_to}"));
            }
            detail.push(match alias.signature_text() {
                Some(sig) => format!("signature: {}", sig.lines().next().unwrap_or("")),
                None => "no signature".to_string(),
            });
            let (edit_acc, remove_acc) = (acc.id.clone(), acc.id.clone());
            let actions = div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(
                    small_button(
                        SharedString::from(format!("ident-edit-{}-{index}", acc.id)),
                        "Edit",
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.begin_identity_edit(edit_acc.clone(), Some(index), cx);
                    })),
                )
                .child(
                    small_button(
                        SharedString::from(format!("ident-rm-{}-{index}", acc.id)),
                        "Remove",
                    )
                    .hover(|s| s.bg(theme.danger.opacity(0.12)).text_color(theme.danger))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_identity(&remove_acc, index, cx);
                    })),
                );
            list = list.child(address_row(
                SharedString::from(format!("ident-{}-{index}", acc.id)),
                sent.from_display(),
                detail.join(" \u{b7} "),
                Some(actions.into_any_element()),
            ));
            if editing == Some(Some(index)) {
                list = list.child(self.render_identity_form(theme, cx));
            }
        }
        match editing {
            Some(None) => list = list.child(self.render_identity_form(theme, cx)),
            Some(Some(_)) => {}
            None => {
                let add_acc = acc.id.clone();
                list = list.child(
                    div().pt(px(4.0)).child(
                        fl_button_with_icon(
                            SharedString::from(format!("ident-add-{}", acc.id)),
                            Icon::Plus,
                            "Add address",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .h(theme.target(30.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.begin_identity_edit(add_acc.clone(), None, cx);
                        })),
                    ),
                );
            }
        }
        list.into_any_element()
    }

    /// The alias form: address, name, Reply-To and signature, what is wrong, Save.
    fn render_identity_form(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let editor = &self.identity_editor;
        let mut form = div()
            .mt(px(4.0))
            .p(px(10.0))
            .bg(theme.surf)
            .border_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .gap(px(8.0));
        for field in IdentityField::ORDER {
            let input = ActiveInput::Identity(field);
            let active = self.active_input == input;
            let multiline = field == IdentityField::Signature;
            let wrong = match field {
                IdentityField::Email => editor
                    .error
                    .as_ref()
                    .is_some_and(|e| !e.starts_with("Reply-To")),
                IdentityField::ReplyTo => editor
                    .error
                    .as_ref()
                    .is_some_and(|e| e.starts_with("Reply-To")),
                _ => false,
            };
            let control = div()
                .id(SharedString::from(format!("ident-field-{}", field.label())))
                .w_full()
                .px(px(10.0))
                .bg(theme.bg)
                .fl_field_edge(FieldState::focused(active).error(wrong), theme)
                .when(multiline, |d| d.min_h(theme.sp(72.0)).py(px(8.0)))
                .when(!multiline, |d| {
                    d.h(theme.target(34.0)).flex().items_center()
                })
                .editor_pointer(input, cx)
                .child(editor.buffer(field).render_content(
                    field.placeholder(),
                    active,
                    false,
                    multiline,
                    13.0,
                    18.0,
                    theme,
                ));
            form = form.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(12.0))
                            .child(field.label()),
                    )
                    .child(control),
            );
        }
        if let Some(problem) = &editor.error {
            form = form.child(
                div()
                    .id("ident-error")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(fl_error_mark(theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme.danger)
                            .text_size(theme.sz(12.5))
                            .child(problem.clone()),
                    ),
            );
        }
        form.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.0))
                .child(
                    fl_button("ident-cancel", "Cancel", None, ButtonVariant::Ghost, theme)
                        .h(theme.target(30.0))
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_identity_edit(cx))),
                )
                .child(
                    fl_button("ident-save", "Save", None, ButtonVariant::Primary, theme)
                        .h(theme.target(30.0))
                        .on_click(cx.listener(|this, _, _, cx| this.save_identity_edit(cx))),
                ),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_caret_keeps_its_place_around_a_changed_signature() {
        let range = 10..20;
        assert_eq!(shifted(4, &range, 3), 4);
        assert_eq!(shifted(10, &range, 3), 10);
        assert_eq!(shifted(25, &range, 3), 18);
        assert_eq!(shifted(15, &range, 3), 13);
        // Inserting at the caret leaves it before the new text.
        assert_eq!(shifted(7, &(7..7), 5), 7);
        assert_eq!(shifted(9, &(7..7), 5), 14);
    }

    #[test]
    fn a_reply_tail_is_what_follows_its_signature() {
        let sig = signature_block("Ada");
        let quote = "\n\nOn Monday, Sam wrote:\n> hi";
        assert_eq!(
            tail_after_signature(&format!("\n\n{sig}{quote}"), Some(&sig)),
            quote
        );
        assert_eq!(tail_after_signature(quote, Some(&sig)), quote);
        assert_eq!(tail_after_signature(quote, None), quote);
        assert_eq!(tail_after_signature("", None), "");
    }
}
