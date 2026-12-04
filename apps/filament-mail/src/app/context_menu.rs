//! Right-click context menus: what was clicked, which actions it offers, and how they run.
//!
//! One menu can be open at a time. It is rendered as a deferred overlay above everything
//! else, closes on an outside click, Escape, Tab or choosing an item, and takes Up/Down/
//! Home/End/Enter/Space from `MailApp::on_key_down` while open.

use super::links::{self, MailtoLink};
use super::mobile::SafeInsets;
use super::shortcuts::Command as Cmd;
use super::{ActiveInput, MailApp, SettingsTab};
use filament_ui::{
    FONT_MONO, FilamentTheme, MENU_TOUCH_ROW_HEIGHT, MenuItem, SelectableText, fl_bottom_sheet,
    fl_menu_with_row_height, menu_first_selectable, menu_last_selectable, menu_step,
};
use gpui::{
    AnyElement, ClipboardItem, Context, Corner, Entity, Keystroke, MouseButton, MouseDownEvent,
    Pixels, Point, SharedString, Window, anchored, deferred, div, prelude::*, px,
};
use mail_core::{FolderRole, FolderSelection, Message};
#[cfg(not(target_os = "android"))]
use std::process::{Command, Stdio};

/// What a context menu was opened on.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ContextTarget {
    Thread(String),
    Folder(FolderSelection),
    /// `None` is the unified "All accounts" entry.
    Account(Option<String>),
    /// A message card in the reading pane; `plain_body` when the click landed on its
    /// plain-text body (adds Copy / Select all for the body's selectable text).
    Message {
        message_id: String,
        plain_body: bool,
    },
    Attachment {
        message_id: String,
        part_index: usize,
        filename: String,
    },
    Input(ActiveInput),
    /// The Forward button in the reading pane's action bar.
    ForwardButton,
    /// The ⋯ button of a message (or of the open conversation's latest one).
    MessageMenu(String),
    /// The list header's filter button.
    FilterMenu,
    /// The app menu (☰) in the title bar.
    AppMenu,
    /// The composer's From button: which account sends.
    ComposeFrom,
    /// The menu in a phone composer's top bar.
    ComposeMenu,
    /// A message's HTML body, or a web or mail address in its plain-text body
    /// (`link`, with no HTML).
    HtmlBody {
        message_id: String,
        link: Option<String>,
        selection: Option<String>,
    },
    /// The composer's Send later menu (`app/later.rs`).
    SendLater,
    /// The Snooze menu for these conversations.
    Snooze(Vec<String>),
}

/// Printing and Save as PDF are offered where the print service is (the
/// Linux desktop).
const PRINTING: bool = cfg!(target_os = "linux");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContextAction {
    OpenThread,
    /// Start selection mode with the conversation chosen.
    Select,
    Reply,
    ReplyAll,
    /// Open the reply box in the full composer, or return an expanded reply to the box.
    ExpandReply,
    Forward,
    ForwardAsAttachment,
    Archive,
    ToggleFlag,
    ToggleRead,
    MarkRead,
    MarkUnread,
    Delete,
    OpenFolder,
    MarkFolderRead,
    /// Empty Trash or Junk (`app/empty_folder.rs`).
    EmptyFolder,
    OpenAccount,
    ComposeFromAccount,
    SyncNow,
    AccountSettings,
    CopyBodySelection,
    SelectAllBody,
    CopyMessageText,
    ToggleHtml,
    OpenAttachment,
    SaveAttachment,
    SaveAttachmentAs,
    Cut,
    Copy,
    Paste,
    SelectAll,
    OpenLink,
    CopyLink,
    ExportBugReport,
    ViewSource,
    /// Unsubscribe from the message's mailing list.
    Unsubscribe,
    /// Print the conversation or message.
    Print,
    /// Save the conversation or message as PDF.
    SavePdf,
    MoveTo,
    /// Move to Junk, or out of it.
    ReportSpam,
    ToggleOriginalColors,
    /// Find in the open conversation.
    FindInConversation,
    /// The composer's Attach files, Save draft and (on a phone, with Undo) Discard.
    AttachToCompose,
    SaveComposeDraft,
    DiscardCompose,
    FilterAll,
    FilterUnread,
    FilterFlagged,
    NewFolder,
    NewSubfolder,
    RenameFolder,
    DeleteFolder,
    OpenSettings,
    OpenKeyboardShortcuts,
    OpenAbout,
    Quit,
    /// Send from the composer with the account at this index.
    ComposeFrom(usize),
    /// Replace the misspelled word with the suggestion at this index.
    SpellReplace(usize),
    /// Add the misspelled word to the personal dictionary.
    SpellAddWord,
    /// Send later or snooze until this ready-made time.
    Later(mail_core::later::LaterChoice),
    /// Send later or snooze: "Pick date & time…".
    PickLater,
    Unsnooze,
    /// Open the Snooze menu (or Send later's) in this menu's place.
    SnoozeMenu,
    SendLaterMenu,
}

pub(super) struct ContextMenuState {
    position: Point<Pixels>,
    target: ContextTarget,
    items: Vec<MenuItem>,
    actions: Vec<Option<ContextAction>>,
    highlighted: Option<usize>,
    /// Opened from a phone's top bar rather than from what it is about.
    in_top_bar: bool,
    /// A link menu's address is shown whole rather than shortened.
    header_expanded: bool,
}

impl ContextMenuState {
    pub(super) fn target(&self) -> &ContextTarget {
        &self.target
    }

    /// Whether the phone top bar's button opened it (see [`MailApp::open_top_bar_menu`]).
    pub(super) fn in_top_bar(&self) -> bool {
        self.in_top_bar
    }

    /// Highlights the first item, for a menu opened from the keyboard.
    pub(super) fn highlight_first(&mut self) {
        self.highlighted = menu_step(&self.items, None, 1);
    }
}

#[derive(Default)]
struct MenuBuilder {
    items: Vec<MenuItem>,
    actions: Vec<Option<ContextAction>>,
}

impl MenuBuilder {
    fn item(&mut self, label: impl Into<String>, kbd: Option<SharedString>, action: ContextAction) {
        self.item_enabled(label, kbd, action, true);
    }

    fn item_enabled(
        &mut self,
        label: impl Into<String>,
        kbd: Option<SharedString>,
        action: ContextAction,
        enabled: bool,
    ) {
        let mut item = MenuItem::new(label.into()).disabled(!enabled);
        if let Some(k) = kbd {
            item = item.kbd(k);
        }
        self.items.push(item);
        self.actions.push(Some(action));
    }

    fn danger(&mut self, label: impl Into<String>, kbd: Option<SharedString>, action: ContextAction) {
        self.item(label, kbd, action);
        if let Some(last) = self.items.pop() {
            self.items.push(last.danger());
        }
    }

    fn separator(&mut self) {
        // Never lead with, or double up, separators.
        if self.items.last().is_some_and(|it| !it.separator) {
            self.items.push(MenuItem::separator());
            self.actions.push(None);
        }
    }

    fn finish(mut self) -> (Vec<MenuItem>, Vec<Option<ContextAction>>) {
        while self.items.last().is_some_and(|it| it.separator) {
            self.items.pop();
            self.actions.pop();
        }
        (self.items, self.actions)
    }
}

fn build_app_menu(
    settings_hint: Option<SharedString>,
    quit_hint: Option<SharedString>,
) -> (Vec<MenuItem>, Vec<Option<ContextAction>>) {
    use ContextAction as A;
    let mut m = MenuBuilder::default();
    m.item("Settings", settings_hint, A::OpenSettings);
    m.item("Keyboard Shortcuts", None, A::OpenKeyboardShortcuts);
    m.separator();
    m.item("About", None, A::OpenAbout);
    m.item("Quit", quit_hint, A::Quit);
    m.finish()
}

impl ActiveInput {
    pub(super) fn is_multiline(self) -> bool {
        matches!(
            self,
            ActiveInput::QuickReply
                | ActiveInput::ComposeBody
                | ActiveInput::SettingsSignature
                | ActiveInput::Identity(super::identities::IdentityField::Signature)
        )
    }

    /// One of the composer's fields.
    pub(super) fn is_compose(self) -> bool {
        matches!(
            self,
            ActiveInput::ComposeTo
                | ActiveInput::ComposeCc
                | ActiveInput::ComposeBcc
                | ActiveInput::ComposeSubject
                | ActiveInput::ComposeBody
        )
    }

    pub(super) fn is_masked(self) -> bool {
        self == ActiveInput::AddPassword
    }
}

/// A right-mouse-down listener that opens a context menu for `target` at the pointer.
pub(super) fn on_right_click(
    target: ContextTarget,
    cx: &mut Context<MailApp>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
        cx.stop_propagation();
        this.open_context_menu(ev.position, target.clone(), cx);
    })
}

/// Adds the right-click context menu for `target` to an element.
pub(super) trait ContextMenuExt: InteractiveElement + Sized {
    fn context_menu(self, target: ContextTarget, cx: &mut Context<MailApp>) -> Self {
        self.on_mouse_down(MouseButton::Right, on_right_click(target, cx))
    }
}

impl<E: InteractiveElement + Sized> ContextMenuExt for E {}

impl MailApp {
    /// Entry point for the HTML body's `HtmlViewEvent::ContextMenu`.
    pub fn open_html_context_menu(
        &mut self,
        position: Point<Pixels>,
        message_id: String,
        link: Option<String>,
        selection: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let selection = selection.filter(|s| !s.is_empty());
        let link = link.filter(|l| !l.trim().is_empty());
        self.open_context_menu(
            position,
            ContextTarget::HtmlBody {
                message_id,
                link,
                selection,
            },
            cx,
        );
    }

    /// Opens a link clicked or chosen in a message body. http(s) goes to the desktop
    /// browser; `mailto:` opens the in-app composer prefilled; anything else is refused.
    pub fn open_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let url = url.trim();
        if let Some(mailto) = links::parse_mailto(url) {
            self.open_mailto_compose(mailto, cx);
            return;
        }
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            match xdg_open(url) {
                Ok(()) => self.set_status("Opened link in browser"),
                Err(err) => self.set_error(format!("Could not open link: {err}")),
            }
        } else {
            self.set_error("Blocked link with an unsupported scheme");
        }
        cx.notify();
    }

    /// Opens the composer for a launch from the desktop: blank for an empty string,
    /// else from the `mailto:` link.
    pub(crate) fn open_launch_compose(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.show_onboarding || self.config.accounts.is_empty() && !self.demo_mode {
            return;
        }
        match links::parse_mailto(url) {
            Some(link) => self.open_mailto_compose(link, cx),
            None => {
                self.park_open_compose(cx);
                self.open_compose(cx);
            }
        }
    }

    fn open_mailto_compose(&mut self, link: MailtoLink, cx: &mut Context<Self>) {
        self.close_context_menu(cx);
        self.park_open_compose(cx);
        self.open_compose(cx);
        self.compose_to.set_text(link.to.join(", "));
        self.compose_cc.set_text(link.cc.join(", "));
        self.compose_show_cc = !link.cc.is_empty();
        self.compose_bcc.set_text(link.bcc.join(", "));
        self.compose_show_bcc = !link.bcc.is_empty();
        self.compose_subject.set_text(link.subject);
        let signature = self.signature_block(&self.compose_account_id, &self.compose_sender.email);
        let body = match signature {
            Some(sig) if link.body.is_empty() => format!("\n\n{sig}"),
            Some(sig) => format!("{}\n\n{sig}", link.body),
            None => link.body,
        };
        self.compose_body.set_text(body);
        self.compose_attachments.clear();
        self.compose_in_reply_to = None;
        self.compose_references.clear();
        self.mark_compose_baseline();
        self.active_input = if self.compose_to.is_empty() {
            ActiveInput::ComposeTo
        } else if self.compose_subject.is_empty() {
            ActiveInput::ComposeSubject
        } else {
            ActiveInput::ComposeBody
        };
        cx.notify();
    }

    pub(super) fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        target: ContextTarget,
        cx: &mut Context<Self>,
    ) {
        if let ContextTarget::Input(input) = target {
            // Right-clicking a field focuses it, so Cut/Paste land where the menu points.
            self.active_input = input;
        }
        // A long press (or right click) on an address in a plain-text body gets
        // the menu a link has.
        let target = match target {
            ContextTarget::Message {
                message_id,
                plain_body: true,
            } => match self.plain_link_at(&message_id, position, cx) {
                Some(link) => ContextTarget::HtmlBody {
                    selection: self.plain_body_selection(&message_id, cx),
                    message_id,
                    link: Some(link),
                },
                None => ContextTarget::Message {
                    message_id,
                    plain_body: true,
                },
            },
            target => target,
        };
        // The message's menu starts with spelling suggestions for the word at the caret.
        self.spell_menu = if target == ContextTarget::Input(ActiveInput::ComposeBody) {
            self.misspelling_at(self.compose_body.buffer.cursor())
        } else {
            None
        };
        let (items, actions) = self.context_items(&target, cx);
        if items.is_empty() {
            self.context_menu = None;
        } else {
            self.context_menu = Some(ContextMenuState {
                position,
                target,
                items,
                actions,
                highlighted: None,
                in_top_bar: false,
                header_expanded: false,
            });
        }
        cx.notify();
    }

    /// A menu from a button in the phone's top bar, which shows it open; the same
    /// menu's own button elsewhere (a message's ···) does not.
    pub(super) fn open_top_bar_menu(
        &mut self,
        position: Point<Pixels>,
        target: ContextTarget,
        cx: &mut Context<Self>,
    ) {
        self.open_context_menu(position, target, cx);
        if let Some(menu) = self.context_menu.as_mut() {
            menu.in_top_bar = true;
        }
    }

    /// The web or mail address under `position` in a message's plain-text body.
    fn plain_link_at(
        &self,
        message_id: &str,
        position: Point<Pixels>,
        cx: &Context<Self>,
    ) -> Option<String> {
        self.plain_body_views(message_id)?.iter().find_map(|view| {
            let view = view.read(cx);
            view.bounds()
                .contains(&position)
                .then(|| links::url_at(view.text(), view.index_at(position)))
                .flatten()
        })
    }

    pub(super) fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    /// The thread a context menu is currently open on, for row highlighting.
    pub(super) fn context_thread_id(&self) -> Option<&str> {
        match self.context_menu.as_ref()?.target() {
            ContextTarget::Thread(id) => Some(id.as_str()),
            _ => None,
        }
    }

    /// Keyboard handling while a menu is open. The menu is modal: every key ends here.
    pub(super) fn context_menu_key(&mut self, ks: &Keystroke, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        let next = match ks.key.as_str() {
            "down" => menu_step(&menu.items, menu.highlighted, 1),
            "up" => menu_step(&menu.items, menu.highlighted, -1),
            "home" | "pageup" => menu_first_selectable(&menu.items),
            "end" | "pagedown" => menu_last_selectable(&menu.items),
            "enter" | "space" => {
                if let Some(idx) = menu.highlighted {
                    self.choose_context_item(idx, cx);
                }
                return;
            }
            "escape" | "tab" => {
                self.close_context_menu(cx);
                return;
            }
            _ => return,
        };
        if next != menu.highlighted {
            menu.highlighted = next;
            cx.notify();
        }
    }

    fn choose_context_item(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        cx.notify();
        let selectable = menu.items.get(idx).is_some_and(MenuItem::is_selectable);
        if let (true, Some(Some(action))) = (selectable, menu.actions.get(idx).copied()) {
            // Acting on the chosen conversations ends selection mode (Move once a
            // folder is chosen).
            let ends_selection = self.selection_mode_on()
                && action != ContextAction::MoveTo
                && action != ContextAction::SnoozeMenu
                && matches!(&menu.target, ContextTarget::Thread(id) if self.multi_selected.contains(id));
            // A submenu (Snooze…) opens where this menu was.
            self.later.menu_at = menu.position;
            self.run_context_action(action, menu.target, cx);
            if ends_selection {
                self.end_selection(cx);
            }
        }
    }

    /// A link menu's heading: the address, shortened in the middle to `max_chars`
    /// until a tap shows it whole.
    fn render_menu_link_header(
        &self,
        menu: &ContextMenuState,
        max_chars: usize,
        pad_x: f32,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ContextTarget::HtmlBody {
            link: Some(link), ..
        } = menu.target()
        else {
            return None;
        };
        let shown = if menu.header_expanded {
            link.clone()
        } else {
            links::middle_truncate(link, max_chars)
        };
        let shortened = shown.len() != link.len();
        Some(
            div()
                .id("context-menu-link")
                .w_full()
                .px(px(pad_x))
                .pt(px(10.0))
                .pb(px(8.0))
                .border_b_1()
                .border_color(theme.line.opacity(0.6))
                .font_family(FONT_MONO)
                .text_color(theme.mute)
                .text_size(theme.sz(12.0))
                .line_height(theme.sz(17.0))
                .when(shortened || menu.header_expanded, |d| {
                    d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                        if let Some(menu) = this.context_menu.as_mut() {
                            menu.header_expanded = !menu.header_expanded;
                            cx.notify();
                        }
                    }))
                })
                .child(shown)
                .into_any_element(),
        )
    }

    pub(super) fn render_context_menu(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.context_menu.as_ref()?;
        // Rows a finger can hit on a phone.
        let row_height = if self.mobile_layout {
            MENU_TOUCH_ROW_HEIGHT
        } else {
            filament_ui::tokens::CONTROL_MD
        };
        let panel = fl_menu_with_row_height(
            "context-menu",
            &menu.items,
            menu.highlighted,
            row_height,
            theme,
            cx.listener(|this, idx: &usize, _window, cx| this.choose_context_item(*idx, cx)),
            cx.listener(|this, idx: &Option<usize>, _window, cx| {
                if let Some(menu) = this.context_menu.as_mut()
                    && menu.highlighted != *idx
                {
                    menu.highlighted = *idx;
                    cx.notify();
                }
            }),
        );

        if self.mobile_layout {
            // A phone's menus rise from the bottom edge, full width, under the thumb.
            // The address fits on two lines of the sheet until it is tapped.
            // A Geist Mono character is 0.61em wide, at the header's text size.
            let char_w = f32::from(theme.sz(12.0)) * 0.61;
            let chars = ((self.reader_width - 40.0) / char_w).max(16.0) as usize * 2;
            let header = self.render_menu_link_header(menu, chars, 20.0, theme, cx);
            let app = cx.entity().downgrade();
            let sheet = fl_bottom_sheet(
                "context-sheet",
                theme,
                move |_, cx| {
                    app.update(cx, |this, cx| this.close_context_menu(cx)).ok();
                },
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .pb(px(SafeInsets::current().effective_bottom()))
                    .children(header)
                    .child(panel.w_full().min_w_0().border_0().px(px(8.0))),
            );
            return Some(deferred(sheet).with_priority(1).into_any_element());
        }

        let panel = match self.render_menu_link_header(menu, 48, 16.0, theme, cx) {
            // The address sits over the items, in the menu's frame.
            Some(header) => div()
                .id("context-menu-frame")
                .max_w(theme.sp(380.0))
                .flex()
                .flex_col()
                .bg(theme.surf)
                .border_1()
                .border_color(theme.line)
                .occlude()
                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                .child(header)
                .child(panel.border_0())
                .into_any_element(),
            None => panel.into_any_element(),
        };
        let mut anchored_menu = anchored()
            .position(menu.position)
            .snap_to_window_with_margin(px(8.0))
            .child(panel);
        // Menus of buttons at the right edge open leftwards, under the button.
        let right_edge = match menu.target() {
            ContextTarget::AppMenu | ContextTarget::ComposeMenu => true,
            ContextTarget::MessageMenu(_) => self.mobile_layout,
            _ => false,
        };
        if right_edge {
            anchored_menu = anchored_menu.anchor(Corner::TopRight);
        }
        // Send later's button is at the composer's foot: its menu opens upwards.
        if *menu.target() == ContextTarget::SendLater {
            anchored_menu = anchored_menu.anchor(Corner::BottomRight);
        }

        // A full-window layer under the menu swallows the click that dismisses it, so
        // closing a menu never also clicks whatever was underneath.
        let layer = div()
            .id("context-menu-layer")
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.close_context_menu(cx);
            }))
            .on_scroll_wheel(cx.listener(|this, _, _window, cx| this.close_context_menu(cx)))
            .child(anchored_menu);
        Some(deferred(layer).with_priority(1).into_any_element())
    }

    pub(super) fn find_message(&self, message_id: &str) -> Option<&Message> {
        self.store
            .threads
            .iter()
            .flat_map(|t| t.messages.iter())
            .find(|m| m.id == message_id)
    }

    pub(super) fn plain_body_views(&self, message_id: &str) -> Option<&Vec<Entity<SelectableText>>> {
        self.plain_views
            .get(&format!("{}|{:?}|{}", message_id, self.theme_mode, self.zoom_percent))
    }

    fn plain_body_selection(&self, message_id: &str, cx: &Context<Self>) -> Option<String> {
        self.plain_selection_text(self.plain_body_views(message_id)?, cx)
    }

    fn context_items(
        &self,
        target: &ContextTarget,
        cx: &Context<Self>,
    ) -> (Vec<MenuItem>, Vec<Option<ContextAction>>) {
        use ContextAction as A;
        let mut m = MenuBuilder::default();
        match target {
            ContextTarget::Thread(id) => {
                let Some(thread) = self.store.threads.iter().find(|t| t.id == *id) else {
                    return m.finish();
                };
                if self.multi_selected.len() > 1 && self.multi_selected.contains(id) {
                    // Several are chosen: the menu acts on all of them.
                    m.item(format!("{} conversations", self.multi_selected.len()), None, A::OpenThread);
                    m.separator();
                    m.item("Archive", None, A::Archive);
                    m.item("Mark read", None, A::MarkRead);
                    m.item("Mark unread", None, A::MarkUnread);
                    m.item("Flag / unflag", None, A::ToggleFlag);
                    m.item("Move to…", self.hint(Cmd::MoveTo), A::MoveTo);
                    if self.can_snooze(&self.multi_selected) {
                        m.item("Snooze…", self.hint(Cmd::Snooze), A::SnoozeMenu);
                    }
                    m.item(self.report_spam_label(), self.hint(Cmd::ReportSpam), A::ReportSpam);
                    m.separator();
                    let trash = self.folder_selection == FolderSelection::Role(FolderRole::Trash);
                    m.danger(if trash { "Delete permanently" } else { "Delete" }, None, A::Delete);
                    return m.finish();
                }
                m.item("Open", None, A::OpenThread);
                if !(self.selection_mode_on() && self.multi_selected.contains(id)) {
                    m.item("Select", None, A::Select);
                }
                m.separator();
                m.item("Reply", self.hint(Cmd::Reply), A::Reply);
                m.item("Reply all", self.hint(Cmd::ReplyAll), A::ReplyAll);
                m.item("Forward", self.hint(Cmd::Forward), A::Forward);
                m.item("Forward as attachment", self.hint(Cmd::ForwardAsAttachment), A::ForwardAsAttachment);
                m.separator();
                m.item_enabled(
                    "Archive",
                    self.hint(Cmd::Archive),
                    A::Archive,
                    thread.folder != FolderRole::Archive,
                );
                m.item("Move to…", self.hint(Cmd::MoveTo), A::MoveTo);
                if self.can_snooze(std::slice::from_ref(id)) {
                    let snoozed = self.store.snoozed.contains_key(id);
                    m.item(
                        if snoozed { "Change snooze…" } else { "Snooze…" },
                        self.hint(Cmd::Snooze),
                        A::SnoozeMenu,
                    );
                    if snoozed {
                        m.item("Unsnooze", None, A::Unsnooze);
                    }
                }
                m.item(self.report_spam_label(), self.hint(Cmd::ReportSpam), A::ReportSpam);
                m.item(
                    if thread.flagged { "Unflag" } else { "Flag" },
                    self.hint(Cmd::ToggleFlag),
                    A::ToggleFlag,
                );
                m.item(
                    if thread.unread {
                        "Mark read"
                    } else {
                        "Mark unread"
                    },
                    self.hint(Cmd::ToggleUnread),
                    A::ToggleRead,
                );
                if PRINTING {
                    m.separator();
                    m.item("Print…", None, A::Print);
                    m.item("Save as PDF…", None, A::SavePdf);
                }
                m.separator();
                m.danger(
                    if thread.folder == FolderRole::Trash {
                        "Delete permanently"
                    } else {
                        "Delete"
                    },
                    self.hint(Cmd::Delete),
                    A::Delete,
                );
            }
            ContextTarget::Folder(sel) => {
                m.item("Open", None, A::OpenFolder);
                m.item_enabled(
                    "Mark all as read",
                    None,
                    A::MarkFolderRead,
                    self.folder_unread_count(sel) > 0,
                );
                if let Some(role) = super::empty_folder::emptiable_role(sel) {
                    m.danger(format!("Empty {}…", role.display_name()), None, A::EmptyFolder);
                }
                if matches!(sel, FolderSelection::Custom { .. }) {
                    m.separator();
                    m.item("New sub-folder…", None, A::NewSubfolder);
                    m.item("Rename…", None, A::RenameFolder);
                    m.danger("Delete…", None, A::DeleteFolder);
                }
                m.separator();
                m.item_enabled("Sync now", self.hint(Cmd::Sync), A::SyncNow, !self.is_syncing);
                m.separator();
                m.item("Account settings…", self.hint(Cmd::Settings), A::AccountSettings);
            }
            ContextTarget::Account(account) => {
                m.item("Open", None, A::OpenAccount);
                if let Some(acc) = account.as_deref().and_then(|a| self.store.account_by_id(a)) {
                    m.item(format!("Compose from {}", acc.label), None, A::ComposeFromAccount);
                    m.item("New folder…", None, A::NewFolder);
                }
                m.item_enabled("Sync now", self.hint(Cmd::Sync), A::SyncNow, !self.is_syncing);
                m.separator();
                m.item("Account settings…", self.hint(Cmd::Settings), A::AccountSettings);
            }
            ContextTarget::Message {
                message_id,
                plain_body,
            } => {
                if *plain_body {
                    let has_sel = self.plain_body_selection(message_id, cx).is_some();
                    m.item_enabled("Copy", Some("Ctrl+C".into()), A::CopyBodySelection, has_sel);
                    m.item_enabled(
                        "Select all",
                        None,
                        A::SelectAllBody,
                        self.plain_body_views(message_id).is_some(),
                    );
                    m.separator();
                }
                self.message_items(&mut m, message_id);
            }
            ContextTarget::HtmlBody {
                message_id,
                link,
                selection,
            } => {
                // A link's own actions come first (its address heads the menu).
                // There is no share service to offer here: neither the Linux
                // desktop nor the Android bridge has one yet.
                if let Some(link) = link {
                    let mailto = links::parse_mailto(link).is_some();
                    m.item(
                        if mailto {
                            "Write to this address"
                        } else {
                            "Open link"
                        },
                        None,
                        A::OpenLink,
                    );
                    m.item(
                        if mailto {
                            "Copy email address"
                        } else {
                            "Copy link"
                        },
                        None,
                        A::CopyLink,
                    );
                    m.separator();
                }
                if link.is_none() || selection.is_some() {
                    m.item_enabled(
                        "Copy",
                        Some("Ctrl+C".into()),
                        A::CopyBodySelection,
                        selection.is_some(),
                    );
                    m.separator();
                }
                // A finger pressing a link wants the link; the message's own
                // actions are in its ··· menu.
                if link.is_none() || !self.mobile_layout {
                    self.message_items(&mut m, message_id);
                }
            }
            ContextTarget::MessageMenu(message_id) => {
                let latest = self
                    .selected_thread_index()
                    .and_then(|idx| self.store.threads[idx].messages.last())
                    .is_some_and(|m| m.id == *message_id);
                // The keys answer the newest message, so only its menu shows them.
                self.message_reply_items(&mut m, latest);
                m.separator();
                if self.mobile_layout && latest {
                    // A phone's reader has no room for these: its header scrolls away.
                    m.item("Move to\u{2026}", None, A::MoveTo);
                    let open: Vec<String> = self.selected_thread_id.clone().into_iter().collect();
                    if self.can_snooze(&open) {
                        m.item("Snooze\u{2026}", None, A::SnoozeMenu);
                    }
                    m.item(
                        "Find in conversation",
                        self.hint(Cmd::FindInMessage),
                        A::FindInConversation,
                    );
                    m.separator();
                }
                let msg = self.find_message(message_id);
                let html_shown = self.config.prefer_html && msg.is_some_and(|m| m.raw_html.is_some());
                let has_html = msg.is_some_and(|m| m.raw_html.is_some());
                m.item_enabled("Copy text", None, A::CopyMessageText, msg.is_some());
                m.item("View source", None, A::ViewSource);
                if msg.is_some_and(|m| self.unsubscribe_method(m).is_some()) {
                    m.item("Unsubscribe\u{2026}", None, A::Unsubscribe);
                }
                if PRINTING {
                    m.separator();
                    m.item_enabled("Print message…", None, A::Print, msg.is_some());
                    m.item_enabled("Save message as PDF…", None, A::SavePdf, msg.is_some());
                }
                m.separator();
                m.item_enabled(
                    if self.html_original_colors.contains(message_id) {
                        "Adapt colours to theme"
                    } else {
                        "Original colours"
                    },
                    None,
                    A::ToggleOriginalColors,
                    html_shown && self.theme_mode == filament_ui::ThemeMode::Dark,
                );
                m.item_enabled(
                    if self.config.prefer_html {
                        "Plain text"
                    } else {
                        "Show HTML"
                    },
                    self.hint(Cmd::ToggleHtml),
                    A::ToggleHtml,
                    has_html,
                );
                m.separator();
                m.item(self.report_spam_label(), self.hint(Cmd::ReportSpam), A::ReportSpam);
                m.separator();
                m.item(
                    "Export for bug report",
                    self.hint(Cmd::ExportBugReport),
                    A::ExportBugReport,
                );
            }
            ContextTarget::FilterMenu => {
                m.item("All conversations", self.hint(Cmd::FilterAll), A::FilterAll);
                m.item("Unread only", self.hint(Cmd::FilterUnread), A::FilterUnread);
                m.item("Flagged only", self.hint(Cmd::FilterFlagged), A::FilterFlagged);
            }
            ContextTarget::ForwardButton => {
                m.item("Forward", self.hint(Cmd::Forward), A::Forward);
                m.item("Forward as attachment", self.hint(Cmd::ForwardAsAttachment), A::ForwardAsAttachment);
            }
            ContextTarget::AppMenu => {
                return build_app_menu(self.hint(Cmd::Settings), self.hint(Cmd::Quit));
            }
            ContextTarget::Attachment { .. } => {
                m.item("Open", None, A::OpenAttachment);
                m.item("Save to Downloads", None, A::SaveAttachment);
                m.item("Save as…", None, A::SaveAttachmentAs);
            }
            ContextTarget::ComposeFrom => {
                for (idx, choice) in self.sender_choices().iter().enumerate() {
                    let label = format!("{} · {}", choice.account_label, choice.identity.email);
                    let now = self.is_compose_from(choice).then(|| SharedString::from("current"));
                    m.item(label, now, A::ComposeFrom(idx));
                }
            }
            ContextTarget::SendLater | ContextTarget::Snooze(_) => {
                let snooze = matches!(target, ContextTarget::Snooze(_));
                for (label, when, choice) in self.later_choices(snooze) {
                    if self.mobile_layout {
                        // A phone's sheet has no hint column: the time joins the label.
                        m.item(format!("{label} · {when}"), None, A::Later(choice));
                    } else {
                        m.item(label, Some(when.into()), A::Later(choice));
                    }
                }
                m.separator();
                m.item("Pick date & time\u{2026}", None, A::PickLater);
                if let ContextTarget::Snooze(ids) = target
                    && ids.iter().any(|id| self.store.snoozed.contains_key(id))
                {
                    m.separator();
                    m.item("Unsnooze", None, A::Unsnooze);
                }
            }
            ContextTarget::ComposeMenu => {
                m.item("Attach files\u{2026}", None, A::AttachToCompose);
                m.item("Save draft", None, A::SaveComposeDraft);
                m.item("Send later\u{2026}", None, A::SendLaterMenu);
                let choices = self.sender_choices();
                if choices.len() > 1 {
                    m.separator();
                    for (idx, choice) in choices.iter().enumerate() {
                        if !self.is_compose_from(choice) {
                            let label = format!("Send from {}", choice.identity.email);
                            m.item(label, None, A::ComposeFrom(idx));
                        }
                    }
                }
                m.separator();
                m.danger("Discard", None, A::DiscardCompose);
            }
            ContextTarget::Input(input) => {
                let input = *input;
                let masked = input.is_masked();
                if let Some((_, suggestions)) = &self.spell_menu {
                    if suggestions.is_empty() {
                        m.item_enabled("No suggestions", None, A::SpellAddWord, false);
                    }
                    for (idx, word) in suggestions.iter().enumerate() {
                        m.item(word.clone(), None, A::SpellReplace(idx));
                    }
                    m.separator();
                    m.item("Add to dictionary", None, A::SpellAddWord);
                    m.separator();
                }
                let (can_copy, has_text) = self
                    .buffer_for(input)
                    .map(|b| (b.can_copy(masked), !b.is_empty()))
                    .unwrap_or((false, false));
                let can_paste = cx
                    .read_from_clipboard()
                    .and_then(|c| c.text())
                    .is_some_and(|t| !t.is_empty())
                    || (matches!(input, ActiveInput::ComposeBody | ActiveInput::QuickReply)
                        && super::paste_image::clipboard_image(cx).is_some());
                m.item_enabled("Cut", Some("Ctrl+X".into()), A::Cut, can_copy);
                m.item_enabled("Copy", Some("Ctrl+C".into()), A::Copy, can_copy);
                m.item_enabled("Paste", Some("Ctrl+V".into()), A::Paste, can_paste);
                m.separator();
                m.item_enabled("Select all", Some("Ctrl+A".into()), A::SelectAll, has_text);
                if input == ActiveInput::QuickReply {
                    m.separator();
                    m.item(
                        "Open in full composer",
                        self.hint(Cmd::ExpandReply),
                        A::ExpandReply,
                    );
                } else if input == ActiveInput::ComposeBody && self.compose_reply_thread.is_some() {
                    m.separator();
                    m.item("Back to reply", self.hint(Cmd::ExpandReply), A::ExpandReply);
                }
            }
        }
        m.finish()
    }

    /// Reply, Reply all, Forward and Forward as attachment for one message, with
    /// the keys' hints when it is the newest message (which they answer).
    fn message_reply_items(&self, m: &mut MenuBuilder, latest: bool) {
        use ContextAction as A;
        let hint = |cmd| if latest { self.hint(cmd) } else { None };
        m.item("Reply", hint(Cmd::Reply), A::Reply);
        m.item("Reply all", hint(Cmd::ReplyAll), A::ReplyAll);
        m.item("Forward", hint(Cmd::Forward), A::Forward);
        m.item(
            "Forward as attachment",
            hint(Cmd::ForwardAsAttachment),
            A::ForwardAsAttachment,
        );
    }

    fn message_items(&self, m: &mut MenuBuilder, message_id: &str) {
        use ContextAction as A;
        let thread_has_html = self
            .selected_thread_index()
            .is_some_and(|idx| self.store.threads[idx].has_html());
        m.item_enabled(
            "Copy message text",
            None,
            A::CopyMessageText,
            self.find_message(message_id).is_some(),
        );
        m.item("View source", None, A::ViewSource);
        if self
            .find_message(message_id)
            .is_some_and(|m| self.unsubscribe_method(m).is_some())
        {
            m.item("Unsubscribe\u{2026}", None, A::Unsubscribe);
        }
        if PRINTING {
            m.separator();
            m.item_enabled(
                "Print message…",
                None,
                A::Print,
                self.find_message(message_id).is_some(),
            );
            m.item_enabled(
                "Save message as PDF…",
                None,
                A::SavePdf,
                self.find_message(message_id).is_some(),
            );
        }
        m.separator();
        let latest = self
            .selected_thread_index()
            .and_then(|idx| self.store.threads[idx].messages.last())
            .is_some_and(|m| m.id == message_id);
        self.message_reply_items(m, latest);
        m.separator();
        m.item_enabled(
            if self.config.prefer_html {
                "Show plain text"
            } else {
                "Show HTML"
            },
            self.hint(Cmd::ToggleHtml),
            A::ToggleHtml,
            thread_has_html,
        );
        m.separator();
        m.item(
            "Export for bug report",
            self.hint(Cmd::ExportBugReport),
            A::ExportBugReport,
        );
    }

    /// Runs a thread action against `thread_id` without opening it (so archiving or
    /// flagging an unread thread from the list does not mark it read), then restores the
    /// conversation that was open before.
    pub(super) fn with_thread_target(
        &mut self,
        thread_id: &str,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        let previous = self.selected_thread_id.clone();
        if previous.as_deref() == Some(thread_id) {
            f(self, cx);
            return;
        }
        // The quick-reply fields follow the selection, so that an action that closes
        // the target stashes the target's draft, not the open conversation's.
        self.stash_quick_reply();
        self.selected_thread_id = Some(thread_id.to_string());
        self.restore_quick_reply(thread_id);
        f(self, cx);
        self.stash_quick_reply();
        self.selected_thread_id = previous;
        if let Some(previous) = self.selected_thread_id.clone() {
            self.restore_quick_reply(&previous);
        }
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    /// Opens `thread_id` unless it is already the open conversation.
    fn open_thread_target(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if self.selected_thread_id.as_deref() != Some(thread_id) {
            self.select_thread(thread_id.to_string(), cx);
        }
    }

    fn run_context_action(
        &mut self,
        action: ContextAction,
        target: ContextTarget,
        cx: &mut Context<Self>,
    ) {
        use ContextAction as A;
        use ContextTarget as T;
        let thread_target = match &target {
            T::Thread(id) => Some(id.clone()),
            _ => None,
        };
        match action {
            // A message's own menu answers that message.
            A::Reply | A::ReplyAll | A::Forward
                if matches!(
                    &target,
                    T::Message { .. } | T::HtmlBody { .. } | T::MessageMenu(_)
                ) =>
            {
                if let T::Message { message_id, .. }
                | T::HtmlBody { message_id, .. }
                | T::MessageMenu(message_id) = &target
                {
                    self.run_message_reply_action(action, message_id, cx);
                }
            }
            A::OpenThread | A::Reply | A::ReplyAll | A::Forward => {
                if let Some(id) = &thread_target {
                    self.open_thread_target(id, cx);
                }
                match action {
                    A::Reply if self.selected_thread_id.is_some() => {
                        self.active_input = ActiveInput::QuickReply;
                    }
                    A::ReplyAll => self.open_reply_all_compose(cx),
                    A::Forward => self.open_forward_compose(cx),
                    _ => {}
                }
            }
            A::Select => {
                if let Some(id) = thread_target {
                    self.enter_selection(id, cx);
                }
            }
            A::ExpandReply => self.toggle_reply_composer(cx),
            A::ForwardAsAttachment => {
                if let Some(id) = &thread_target {
                    self.open_thread_target(id, cx);
                }
                let message_id = match &target {
                    T::Message { message_id, .. } | T::HtmlBody { message_id, .. } => {
                        Some(message_id.clone())
                    }
                    _ => None,
                };
                self.open_forward_as_attachment(message_id, cx);
            }
            A::ExportBugReport => {
                if let T::Message { message_id, .. }
                | T::HtmlBody { message_id, .. }
                | T::MessageMenu(message_id) = target
                {
                    self.export_bug_report(Some(message_id), cx);
                }
            }
            A::Print | A::SavePdf => {
                let (thread_id, message_id) = match &target {
                    T::Thread(id) => (Some(id.clone()), None),
                    T::Message { message_id, .. }
                    | T::HtmlBody { message_id, .. }
                    | T::MessageMenu(message_id) => (None, Some(message_id.clone())),
                    _ => (None, None),
                };
                if action == A::Print {
                    self.print_mail(thread_id, message_id, cx);
                } else {
                    self.save_mail_pdf(thread_id, message_id, cx);
                }
            }
            A::ViewSource => {
                if let T::Message { message_id, .. }
                | T::HtmlBody { message_id, .. }
                | T::MessageMenu(message_id) = target
                {
                    self.open_source_view(message_id, cx);
                }
            }
            A::Unsubscribe => {
                if let T::Message { message_id, .. }
                | T::HtmlBody { message_id, .. }
                | T::MessageMenu(message_id) = target
                {
                    self.open_unsubscribe_dialog(message_id, cx);
                }
            }
            A::ToggleOriginalColors => {
                if let T::MessageMenu(message_id) = target {
                    self.toggle_original_colors(message_id, cx);
                }
            }
            A::FilterAll => self.set_filter(mail_core::FilterMode::All, cx),
            A::FilterUnread => self.set_filter(mail_core::FilterMode::Unread, cx),
            A::FilterFlagged => self.set_filter(mail_core::FilterMode::Flagged, cx),
            A::NewFolder => {
                if let T::Account(Some(account)) = target {
                    self.open_folder_dialog(
                        super::FolderDialogKind::Create { parent: None },
                        account,
                        cx,
                    );
                }
            }
            A::NewSubfolder | A::RenameFolder | A::DeleteFolder => {
                if let T::Folder(FolderSelection::Custom {
                    account_id,
                    mailbox_name,
                }) = target
                {
                    let kind = match action {
                        A::NewSubfolder => super::FolderDialogKind::Create {
                            parent: Some(mailbox_name),
                        },
                        A::RenameFolder => super::FolderDialogKind::Rename {
                            mailbox: mailbox_name,
                        },
                        _ => super::FolderDialogKind::Delete {
                            mailbox: mailbox_name,
                        },
                    };
                    self.open_folder_dialog(kind, account_id, cx);
                }
            }
            A::MoveTo => {
                if let Some(id) = &thread_target {
                    let ids = if self.multi_selected.len() > 1 && self.multi_selected.contains(id) {
                        self.multi_selected.clone()
                    } else {
                        vec![id.clone()]
                    };
                    self.open_move_dialog(ids, cx);
                } else if let Some(id) = self.selected_thread_id.clone() {
                    // From the open conversation's menu.
                    self.open_move_dialog(vec![id], cx);
                }
            }
            A::ReportSpam => {
                let ids = match &thread_target {
                    Some(id) if self.multi_selected.len() > 1 && self.multi_selected.contains(id) => {
                        self.multi_selected.clone()
                    }
                    Some(id) => vec![id.clone()],
                    None => self.bulk_ids(),
                };
                self.report_spam(ids, cx);
            }
            A::FindInConversation => self.open_find(cx),
            A::AttachToCompose => self.pick_compose_attachments(cx),
            A::SaveComposeDraft => self.save_compose_draft(cx),
            A::DiscardCompose => self.phone_discard_compose(cx),
            A::Archive | A::ToggleFlag | A::Delete | A::MarkRead | A::MarkUnread
                if thread_target
                    .as_ref()
                    .is_some_and(|id| self.multi_selected.len() > 1 && self.multi_selected.contains(id)) =>
            {
                let ids = self.multi_selected.clone();
                match action {
                    A::Archive => self.archive_threads(&ids, cx),
                    A::ToggleFlag => self.flag_threads(&ids, cx),
                    A::MarkRead => self.set_threads_unread(&ids, false, cx),
                    A::MarkUnread => self.set_threads_unread(&ids, true, cx),
                    _ => self.delete_threads(&ids, cx),
                }
            }
            A::MarkRead | A::MarkUnread => {}
            A::Archive | A::ToggleFlag | A::ToggleRead | A::Delete => {
                let run = |app: &mut Self, cx: &mut Context<Self>| match action {
                    A::Archive => app.archive_selected(cx),
                    A::ToggleFlag => app.toggle_flag_selected(cx),
                    A::ToggleRead => app.toggle_unread_selected(cx),
                    _ => app.delete_selected(cx),
                };
                match &thread_target {
                    Some(id) => self.with_thread_target(id, cx, run),
                    None => run(self, cx),
                }
            }
            A::OpenFolder => {
                if let T::Folder(sel) = target {
                    self.open_folder(sel, cx);
                }
            }
            A::MarkFolderRead => {
                if let T::Folder(sel) = target {
                    self.mark_folder_read(sel, cx);
                }
            }
            A::EmptyFolder => {
                if let T::Folder(sel) = &target
                    && let Some(role) = super::empty_folder::emptiable_role(sel)
                {
                    self.request_empty_folder(role, cx);
                }
            }
            A::OpenAccount => {
                if let T::Account(account) = target {
                    self.open_account(account, cx);
                }
            }
            A::ComposeFromAccount => {
                if let T::Account(Some(account)) = target {
                    let fresh = !self.compose_open;
                    self.open_compose(cx);
                    self.set_compose_from(account, String::new(), cx);
                    if fresh {
                        self.mark_compose_baseline();
                    }
                }
            }
            A::SyncNow => self.trigger_sync(cx),
            A::AccountSettings => {
                self.open_settings(cx);
                self.settings_tab = SettingsTab::Accounts;
            }
            A::CopyBodySelection => {
                let text = match &target {
                    T::HtmlBody { selection, .. } => selection.clone(),
                    T::Message { message_id, .. } => self.plain_body_selection(message_id, cx),
                    _ => None,
                };
                if let Some(text) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_status("Copied selection");
                }
            }
            A::SelectAllBody => {
                if let T::Message { message_id, .. } = &target
                    && let Some(views) = self.plain_body_views(message_id).cloned()
                {
                    // Not the hidden quoted history.
                    let shown = self.shown_plain_views(message_id, views.len());
                    for view in views.into_iter().take(shown) {
                        view.update(cx, |v, cx| {
                            v.select_all();
                            cx.notify();
                        });
                    }
                }
            }
            A::CopyMessageText => {
                let id = match &target {
                    T::Message { message_id, .. }
                    | T::HtmlBody { message_id, .. }
                    | T::MessageMenu(message_id) => Some(message_id.as_str()),
                    _ => None,
                };
                if let Some(msg) = id.and_then(|id| self.find_message(id)) {
                    let text = Self::plain_text_of_message(msg);
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_status("Copied message text");
                }
            }
            A::ToggleHtml => self.toggle_prefer_html(cx),
            A::OpenAttachment | A::SaveAttachment | A::SaveAttachmentAs => {
                if let T::Attachment {
                    message_id,
                    part_index,
                    filename,
                } = target
                {
                    match action {
                        A::OpenAttachment => {
                            self.open_attachment(&message_id, Some(part_index), &filename);
                        }
                        A::SaveAttachment => {
                            self.save_attachment(&message_id, Some(part_index), &filename);
                        }
                        _ => {
                            self.save_attachment_as(message_id, part_index, filename, cx);
                        }
                    }
                }
            }
            A::Cut | A::Copy | A::Paste | A::SelectAll => {
                if let T::Input(input) = target {
                    self.active_input = input;
                    let pasted_image =
                        matches!(action, A::Paste) && self.paste_image_from_clipboard(cx);
                    if matches!(action, A::Paste)
                        && !pasted_image
                        && self.paste_recipients(input, cx)
                    {
                        return;
                    }
                    let (multiline, masked) = (input.is_multiline(), input.is_masked());
                    let changed = match self.buffer_for_mut(input) {
                        Some(buf) => match action {
                            A::Cut => buf.cut_selection(masked, cx),
                            A::Copy => {
                                buf.copy_selection(masked, cx);
                                false
                            }
                            A::Paste => !pasted_image && buf.paste_from_clipboard(multiline, cx),
                            _ => {
                                buf.select_all();
                                false
                            }
                        },
                        None => false,
                    };
                    if let Some(buf) = self.buffer_for(input) {
                        buf.publish_primary(masked, cx);
                    }
                    if changed {
                        self.after_input_edit(input, cx);
                    } else if matches!(action, A::SelectAll) {
                        cx.notify();
                    }
                }
            }
            A::OpenLink => {
                if let T::HtmlBody {
                    link: Some(link), ..
                } = &target
                {
                    self.open_link(link, cx);
                }
            }
            A::CopyLink => {
                if let T::HtmlBody {
                    link: Some(link), ..
                } = &target
                {
                    let text = match links::parse_mailto(link) {
                        Some(mailto) if !mailto.to.is_empty() => mailto.to.join(", "),
                        _ => link.clone(),
                    };
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_status("Copied link");
                }
            }
            A::OpenSettings => {
                self.open_settings(cx);
            }
            A::OpenKeyboardShortcuts => {
                self.settings_tab = SettingsTab::Shortcuts;
                self.open_settings(cx);
            }
            A::OpenAbout => {
                self.open_about(cx);
            }
            A::Quit => {
                self.run_command(Cmd::Quit, cx);
            }
            A::ComposeFrom(idx) => self.choose_compose_from(idx, cx),
            A::SpellReplace(idx) => self.replace_misspelling(idx, cx),
            A::SpellAddWord => self.add_misspelling_to_dictionary(cx),
            A::Later(_) | A::PickLater | A::Unsnooze | A::SnoozeMenu | A::SendLaterMenu => {
                self.run_later_action(action, target, cx)
            }
        }
        cx.notify();
    }

    pub(super) fn save_attachment(
        &mut self,
        message_id: &str,
        part_index: Option<usize>,
        filename: &str,
    ) {
        if self.demo_mode {
            self.set_status(format!("Sample attachment: {filename} (connect an account to download)"));
            return;
        }
        let Some(db) = &self.db else {
            self.set_error("Mail database unavailable");
            return;
        };
        match db.save_attachment_part_to_downloads(message_id, part_index, filename) {
            Ok(path) => self.set_status(format!("Saved attachment: {}", path.display())),
            Err(err) => self.set_error(format!("Attachment save failed: {err}")),
        }
    }

    pub(super) fn save_all_attachments(
        &mut self,
        message_id: &str,
        parts: &[(usize, String)],
    ) {
        if self.demo_mode {
            self.set_status(format!(
                "Sample attachments ({}) — connect an account to download",
                parts.len()
            ));
            return;
        }
        let Some(db) = &self.db else {
            self.set_error("Mail database unavailable");
            return;
        };
        let refs: Vec<(usize, &str)> = parts.iter().map(|(i, f)| (*i, f.as_str())).collect();
        match db.save_all_attachments_to_downloads(message_id, &refs) {
            Ok(saved) => {
                if let Some(dir) = saved.first().and_then(|p| p.parent()) {
                    self.set_status(format!(
                        "Saved {} attachments to {}",
                        saved.len(),
                        super::home_relative(dir)
                    ));
                } else {
                    self.set_status(format!("Saved {} attachments", saved.len()));
                }
            }
            Err(err) => self.set_error(format!("Could not save attachments: {err}")),
        }
    }

    fn save_attachment_as(
        &mut self,
        message_id: String,
        part_index: usize,
        filename: String,
        cx: &mut Context<Self>,
    ) {
        if self.demo_mode {
            self.set_status(format!("Sample attachment: {filename} (connect an account to download)"));
            return;
        }
        let dir = mail_core::storage::download_dir();
        let suggested = links::safe_file_name(&filename);
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok(Some(dest))) => {
                let _ = this.update(cx, |app, cx| {
                    let Some(db) = &app.db else {
                        app.set_error("Mail database unavailable");
                        cx.notify();
                        return;
                    };
                    match db.save_attachment_part_to_path(
                        &message_id,
                        Some(part_index),
                        &filename,
                        &dest,
                    ) {
                        Ok(path) => app.set_status(format!(
                            "Saved attachment: {}",
                            super::home_relative(&path)
                        )),
                        Err(err) => app.set_error(format!("Attachment save failed: {err}")),
                    }
                    cx.notify();
                });
            }
            Ok(Err(err)) => {
                let _ = this.update(cx, |app, cx| {
                    app.set_error(format!("Could not open save dialog: {err}"));
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    pub(super) fn open_attachment(
        &mut self,
        message_id: &str,
        part_index: Option<usize>,
        filename: &str,
    ) {
        if self.demo_mode {
            self.set_status(format!("Sample attachment: {filename} (connect an account to open it)"));
            return;
        }
        let Some(db) = &self.db else {
            self.set_error("Mail database unavailable");
            return;
        };
        let bytes = if let Some(idx) = part_index {
            match db.load_attachment_by_index(message_id, idx) {
                Ok(Some((_, _, bytes))) => bytes,
                Ok(None) => match db.load_attachment_bytes(message_id, filename) {
                    Ok(Some((_, bytes))) => bytes,
                    Ok(None) => {
                        self.set_status(format!("{filename} is not stored locally yet"));
                        return;
                    }
                    Err(err) => {
                        self.set_error(format!("Could not read {filename}: {err}"));
                        return;
                    }
                },
                Err(err) => {
                    self.set_error(format!("Could not read {filename}: {err}"));
                    return;
                }
            }
        } else {
            match db.load_attachment_bytes(message_id, filename) {
                Ok(Some((_mime, bytes))) => bytes,
                Ok(None) => {
                    self.set_status(format!("{filename} is not stored locally yet"));
                    return;
                }
                Err(err) => {
                    self.set_error(format!("Could not read {filename}: {err}"));
                    return;
                }
            }
        };
        let mut dir = links::attachment_cache_dir(message_id);
        if let Some(idx) = part_index {
            dir = dir.join(idx.to_string());
        }
        let path = dir.join(links::safe_file_name(filename));
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, bytes))
            .and_then(|()| restrict_to_owner(&path));
        match written.and_then(|()| xdg_open(&path.to_string_lossy())) {
            Ok(()) => self.set_status(format!("Opened {}", path.display())),
            Err(err) => self.set_error(format!("Could not open {filename}: {err}")),
        }
    }

    /// Writes each visible cached attachment of `msg` to the per-message cache
    /// directory and returns the resulting file paths (for forwarding or editing
    /// a saved draft).
    pub(super) fn materialize_message_attachments(&self, msg: &Message) -> Vec<std::path::PathBuf> {
        if self.demo_mode {
            return Vec::new();
        }
        let Some(db) = &self.db else {
            return Vec::new();
        };
        let mut paths = Vec::new();
        for (part_index, att) in msg.visible_attachments_indexed() {
            let bytes = match db.load_attachment_by_index(&msg.id, part_index) {
                Ok(Some((_, _, bytes))) => bytes,
                Ok(None) => match db.load_attachment_bytes(&msg.id, &att.filename) {
                    Ok(Some((_, bytes))) => bytes,
                    _ => continue,
                },
                Err(_) => continue,
            };
            let dir = links::attachment_cache_dir(&msg.id).join(part_index.to_string());
            let path = dir.join(links::safe_file_name(&att.filename));
            if std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::write(&path, bytes))
                .and_then(|()| restrict_to_owner(&path))
                .is_ok()
            {
                paths.push(path);
            }
        }
        paths
    }
}

pub(super) fn restrict_to_owner(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) fn xdg_open(target: &str) -> std::io::Result<()> {
    #[cfg(target_os = "android")]
    {
        mail_core::oauth::open_browser(target)
    }
    #[cfg(not(target_os = "android"))]
    {
        Command::new("xdg-open")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_trims_and_collapses_separators() {
        let mut m = MenuBuilder::default();
        m.separator();
        m.item("Open", None, ContextAction::OpenThread);
        m.separator();
        m.separator();
        m.danger("Delete", Some("#".into()), ContextAction::Delete);
        m.separator();
        let (items, actions) = m.finish();
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_ref()).collect();
        assert_eq!(labels, vec!["Open", "", "Delete"]);
        assert!(items[1].separator);
        assert!(items[2].danger);
        assert_eq!(
            actions,
            vec![
                Some(ContextAction::OpenThread),
                None,
                Some(ContextAction::Delete)
            ]
        );
    }

    #[test]
    fn disabled_items_keep_their_action_but_are_not_selectable() {
        let mut m = MenuBuilder::default();
        m.item_enabled("Cut", Some("Ctrl+X".into()), ContextAction::Cut, false);
        let (items, actions) = m.finish();
        assert!(!items[0].is_selectable());
        assert_eq!(actions[0], Some(ContextAction::Cut));
    }

    #[test]
    fn app_menu_has_expected_items_and_hints() {
        let (items, actions) = build_app_menu(Some("Ctrl+,".into()), Some("Ctrl+Q".into()));
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_ref()).collect();
        assert_eq!(labels, vec!["Settings", "Keyboard Shortcuts", "", "About", "Quit"]);
        assert!(items[2].separator);
        assert_eq!(items[0].kbd.as_ref().map(AsRef::as_ref), Some("Ctrl+,"));
        assert_eq!(items[1].kbd, None);
        assert_eq!(items[3].kbd, None);
        assert_eq!(items[4].kbd.as_ref().map(AsRef::as_ref), Some("Ctrl+Q"));
        assert_eq!(
            actions,
            vec![
                Some(ContextAction::OpenSettings),
                Some(ContextAction::OpenKeyboardShortcuts),
                None,
                Some(ContextAction::OpenAbout),
                Some(ContextAction::Quit),
            ]
        );
    }
}
