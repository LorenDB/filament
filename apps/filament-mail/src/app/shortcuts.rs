//! Keyboard shortcuts: the commands a key can run, their default keys, and the
//! user's overrides from `config.toml` (`[shortcuts]` and `single_key_shortcuts`).
//!
//! Escape, Ctrl+C and text editing keys are fixed and not listed here.

use gpui::{Keystroke, SharedString};
use mail_core::AppConfig;
use std::collections::BTreeMap;

/// Where a command's keys are listened for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    /// Anywhere, including over dialogs. A single-key binding is skipped while
    /// a text field has focus, so typing never triggers it.
    Global,
    /// Only in the main window with no dialog open and no text field focused.
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Command {
    CommandPalette,
    Settings,
    ToggleTheme,
    Close,
    NextThread,
    PreviousThread,
    Reply,
    ReplyAll,
    /// Open the reply box in the full composer, or return it there.
    ExpandReply,
    /// Open the composer's From menu: the address, and account, it sends from.
    ChooseFrom,
    Forward,
    ForwardAsAttachment,
    Compose,
    Archive,
    Delete,
    ToggleFlag,
    ToggleUnread,
    /// Open the Snooze menu for the open (or chosen) conversations.
    Snooze,
    /// Open the composer's Send later menu.
    SendLater,
    Search,
    FindInMessage,
    Print,
    SavePdf,
    Sync,
    ToggleHtml,
    /// Show or hide the quoted history of every message in the open conversation.
    ToggleQuotedText,
    AddAccount,
    FilterAll,
    FilterUnread,
    FilterFlagged,
    ExportBugReport,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleSidebar,
    Quit,
    /// Take back the most recent action that offers Undo.
    Undo,
    /// Open the folder picker for the open (or chosen) conversations.
    MoveTo,
    /// Move to Junk; in a Junk folder, back to the Inbox.
    ReportSpam,
    ScrollPageDown,
    ScrollPageUp,
    /// Page down, and at the bottom go on to the next unread conversation.
    ReadNext,
    ScrollTop,
    ScrollBottom,
    NextMessage,
    PreviousMessage,
    /// Choose every listed conversation (selection mode).
    SelectAll,
    /// Choose or un-choose the conversation at the cursor, starting selection mode.
    ToggleSelection,
    /// Choose the next conversation too, like a Shift-click on it.
    ExtendSelectionDown,
    ExtendSelectionUp,
}

impl Command {
    pub(super) const ALL: [Self; 50] = [
        Self::CommandPalette,
        Self::Settings,
        Self::ToggleTheme,
        Self::Close,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
        Self::ToggleSidebar,
        Self::NextThread,
        Self::PreviousThread,
        Self::Reply,
        Self::ReplyAll,
        Self::ExpandReply,
        Self::ChooseFrom,
        Self::Forward,
        Self::ForwardAsAttachment,
        Self::Compose,
        Self::Archive,
        Self::Delete,
        Self::ToggleFlag,
        Self::ToggleUnread,
        Self::Snooze,
        Self::SendLater,
        Self::Search,
        Self::FindInMessage,
        Self::Print,
        Self::SavePdf,
        Self::Sync,
        Self::ToggleHtml,
        Self::ToggleQuotedText,
        Self::AddAccount,
        Self::FilterAll,
        Self::FilterUnread,
        Self::FilterFlagged,
        Self::ExportBugReport,
        Self::Quit,
        Self::Undo,
        Self::MoveTo,
        Self::ReportSpam,
        Self::ScrollPageDown,
        Self::ScrollPageUp,
        Self::ReadNext,
        Self::ScrollTop,
        Self::ScrollBottom,
        Self::NextMessage,
        Self::PreviousMessage,
        Self::SelectAll,
        Self::ToggleSelection,
        Self::ExtendSelectionDown,
        Self::ExtendSelectionUp,
    ];

    /// Key under `[shortcuts]` in config.toml.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::CommandPalette => "command_palette",
            Self::Settings => "settings",
            Self::ToggleTheme => "toggle_theme",
            Self::Close => "close",
            Self::NextThread => "next_conversation",
            Self::PreviousThread => "previous_conversation",
            Self::Reply => "reply",
            Self::ReplyAll => "reply_all",
            Self::ExpandReply => "expand_reply",
            Self::ChooseFrom => "choose_from",
            Self::Forward => "forward",
            Self::ForwardAsAttachment => "forward_as_attachment",
            Self::Compose => "compose",
            Self::Archive => "archive",
            Self::Delete => "delete",
            Self::ToggleFlag => "toggle_flag",
            Self::ToggleUnread => "toggle_unread",
            Self::Snooze => "snooze",
            Self::SendLater => "send_later",
            Self::Search => "search",
            Self::FindInMessage => "find_in_message",
            Self::Print => "print",
            Self::SavePdf => "save_pdf",
            Self::Sync => "sync",
            Self::ToggleHtml => "toggle_html",
            Self::ToggleQuotedText => "toggle_quoted_text",
            Self::AddAccount => "add_account",
            Self::FilterAll => "filter_all",
            Self::FilterUnread => "filter_unread",
            Self::FilterFlagged => "filter_flagged",
            Self::ExportBugReport => "export_bug_report",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ZoomReset => "zoom_reset",
            Self::ToggleSidebar => "toggle_sidebar",
            Self::Quit => "quit",
            Self::Undo => "undo",
            Self::MoveTo => "move_to",
            Self::ReportSpam => "report_spam",
            Self::ScrollPageDown => "scroll_page_down",
            Self::ScrollPageUp => "scroll_page_up",
            Self::ReadNext => "read_next",
            Self::ScrollTop => "scroll_top",
            Self::ScrollBottom => "scroll_bottom",
            Self::NextMessage => "next_message",
            Self::PreviousMessage => "previous_message",
            Self::SelectAll => "select_all",
            Self::ToggleSelection => "toggle_selection",
            Self::ExtendSelectionDown => "extend_selection_down",
            Self::ExtendSelectionUp => "extend_selection_up",
        }
    }

    /// Name shown in Settings → Shortcuts.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::CommandPalette => "Command palette",
            Self::Settings => "Settings",
            Self::ToggleTheme => "Toggle dark / light theme",
            Self::Close => "Close dialog or conversation",
            Self::NextThread => "Next conversation",
            Self::PreviousThread => "Previous conversation",
            Self::Reply => "Reply",
            Self::ReplyAll => "Reply all",
            Self::ExpandReply => "Expand reply / back to reply",
            Self::ChooseFrom => "Choose the address to send from",
            Self::Forward => "Forward",
            Self::ForwardAsAttachment => "Forward as attachment",
            Self::Compose => "Compose new message",
            Self::Archive => "Archive",
            Self::Delete => "Delete",
            Self::ToggleFlag => "Flag / unflag",
            Self::ToggleUnread => "Mark read / unread",
            Self::Snooze => "Snooze conversation…",
            Self::SendLater => "Send later…",
            Self::Search => "Search",
            Self::FindInMessage => "Find in the open conversation",
            Self::Print => "Print the open conversation",
            Self::SavePdf => "Save the open conversation as PDF",
            Self::Sync => "Sync all accounts",
            Self::ToggleHtml => "Toggle HTML / plain text",
            Self::ToggleQuotedText => "Show / hide quoted text",
            Self::AddAccount => "Add mail account",
            Self::FilterAll => "Show all conversations",
            Self::FilterUnread => "Show unread only",
            Self::FilterFlagged => "Show flagged only",
            Self::ExportBugReport => "Export message for bug report",
            Self::ZoomIn => "Increase text size",
            Self::ZoomOut => "Decrease text size",
            Self::ZoomReset => "Reset text size",
            Self::ToggleSidebar => "Show / hide the folder list",
            Self::Quit => "Quit Filament Mail",
            Self::Undo => "Undo the last action",
            Self::MoveTo => "Move to folder…",
            Self::ReportSpam => "Report spam / Not spam",
            Self::ScrollPageDown => "Scroll the conversation down a page",
            Self::ScrollPageUp => "Scroll the conversation up a page",
            Self::ReadNext => "Page down, then next unread conversation",
            Self::ScrollTop => "Scroll to the top of the conversation",
            Self::ScrollBottom => "Scroll to the bottom of the conversation",
            Self::NextMessage => "Next message in the conversation",
            Self::PreviousMessage => "Previous message in the conversation",
            Self::SelectAll => "Select all conversations",
            Self::ToggleSelection => "Select / deselect conversation",
            Self::ExtendSelectionDown => "Extend the selection down",
            Self::ExtendSelectionUp => "Extend the selection up",
        }
    }

    pub(super) fn scope(self) -> Scope {
        match self {
            Self::CommandPalette
            | Self::Settings
            | Self::ToggleTheme
            | Self::Close
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::ZoomReset
            | Self::ToggleSidebar
            | Self::ExpandReply
            | Self::ChooseFrom
            | Self::SendLater
            | Self::Quit => Scope::Global,
            _ => Scope::List,
        }
    }

    pub(super) fn default_bindings(self) -> &'static [&'static str] {
        match self {
            Self::CommandPalette => &["ctrl-k"],
            Self::Settings => &["ctrl-,"],
            Self::ToggleTheme => &[],
            Self::Close => &["ctrl-w"],
            Self::NextThread => &["down", "j"],
            Self::PreviousThread => &["up", "k"],
            Self::Reply => &["ctrl-r", "r"],
            Self::ReplyAll => &["ctrl-shift-r", "shift-r"],
            // Works while typing a reply and while the full composer is open.
            Self::ExpandReply => &["ctrl-shift-e"],
            // In the composer, like Ctrl+Shift+E.
            Self::ChooseFrom => &["alt-f"],
            Self::Forward => &["f"],
            Self::ForwardAsAttachment => &[],
            Self::Compose => &["ctrl-n"],
            Self::Archive => &["e", "a", "ctrl-e"],
            Self::Delete => &["delete", "backspace", "#"],
            Self::ToggleFlag => &["s"],
            Self::ToggleUnread => &["u"],
            Self::Snooze => &["b"],
            // In the composer, beside Ctrl+Enter's Send.
            Self::SendLater => &["ctrl-shift-enter"],
            Self::Search => &["ctrl-shift-f"],
            Self::FindInMessage => &["ctrl-f"],
            Self::Print => &["ctrl-p"],
            Self::SavePdf => &[],
            Self::Sync => &["f5"],
            Self::ToggleHtml => &[],
            Self::ToggleQuotedText => &[],
            Self::AddAccount => &[],
            Self::FilterAll => &[],
            Self::FilterUnread => &[],
            Self::FilterFlagged => &[],
            // Rarely needed: the message menu and command palette run it.
            Self::ExportBugReport => &[],
            Self::ZoomIn => &["ctrl-=", "ctrl-+", "ctrl-shift-+"],
            Self::ZoomOut => &["ctrl--"],
            Self::ZoomReset => &["ctrl-0"],
            Self::ToggleSidebar => &["ctrl-b"],
            Self::Quit => &["ctrl-q"],
            Self::Undo => &["ctrl-z", "z"],
            Self::MoveTo => &["v"],
            Self::ReportSpam => &["!", "shift-j"],
            Self::ScrollPageDown => &["pagedown"],
            Self::ScrollPageUp => &["pageup", "shift-space"],
            Self::ReadNext => &["space"],
            Self::ScrollTop => &["home"],
            Self::ScrollBottom => &["end"],
            Self::NextMessage => &["n", "alt-down"],
            Self::PreviousMessage => &["p", "alt-up"],
            Self::SelectAll => &["ctrl-a"],
            Self::ToggleSelection => &["x"],
            Self::ExtendSelectionDown => &["shift-down"],
            Self::ExtendSelectionUp => &["shift-up"],
        }
    }

    fn defaults(self) -> Vec<KeyBinding> {
        self.default_bindings()
            .iter()
            .map(|s| KeyBinding::parse(s).expect("default shortcut parses"))
            .collect()
    }
}

/// One key combination, e.g. `shift-r` or `ctrl-k`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct KeyBinding {
    ctrl: bool,
    alt: bool,
    shift: bool,
    platform: bool,
    /// Lowercase key name (`a`, `delete`, `down`) or the literal symbol (`#`, `/`).
    key: String,
}

/// Keys that cannot be bound: Escape always unwinds, and modifier keys only
/// make sense as part of a combination.
const UNBINDABLE: &[&str] = &[
    "escape", "shift", "control", "ctrl", "alt", "platform", "super", "cmd", "function", "fn",
    "capslock",
];

impl KeyBinding {
    /// Parses `ctrl-shift-k`, `Ctrl+Shift+K`, `#`, `delete`. A lone uppercase
    /// letter means Shift plus that letter.
    pub(super) fn parse(text: &str) -> Option<Self> {
        let mut rest = text.trim();
        if rest.is_empty() {
            return None;
        }
        let (mut ctrl, mut alt, mut shift, mut platform) = (false, false, false, false);
        'strip: loop {
            for (names, flag) in [
                (&["ctrl", "control"][..], &mut ctrl),
                (&["alt", "option"][..], &mut alt),
                (&["shift"][..], &mut shift),
                (&["super", "cmd", "platform", "win", "meta"][..], &mut platform),
            ] {
                for name in names {
                    // Keep at least one character after the separator: that is the key.
                    if rest.len() > name.len() + 1
                        && rest[..name.len()].eq_ignore_ascii_case(name)
                        && matches!(rest.as_bytes()[name.len()], b'-' | b'+')
                    {
                        *flag = true;
                        rest = &rest[name.len() + 1..];
                        continue 'strip;
                    }
                }
            }
            break;
        }
        let mut key = rest.to_string();
        let mut chars = key.chars();
        if let (Some(c), None) = (chars.next(), chars.next())
            && c.is_ascii_uppercase()
        {
            shift = true;
            key = c.to_ascii_lowercase().to_string();
        } else if key.chars().count() > 1 {
            key = key.to_ascii_lowercase();
        }
        if UNBINDABLE.contains(&key.as_str()) {
            return None;
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            platform,
            key,
        })
    }

    /// Text stored in config.toml, e.g. `ctrl-shift-k`.
    pub(super) fn unparse(&self) -> String {
        let mut out = String::new();
        for (on, name) in [
            (self.ctrl, "ctrl-"),
            (self.alt, "alt-"),
            (self.shift, "shift-"),
            (self.platform, "super-"),
        ] {
            if on {
                out.push_str(name);
            }
        }
        out.push_str(&self.key);
        out
    }

    /// Text for keycaps and tooltips, e.g. `Ctrl+Shift+K`, `#`, `Down`.
    pub(super) fn display(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (on, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.platform, "Super"),
        ] {
            if on {
                parts.push(name.to_string());
            }
        }
        parts.push(display_key(&self.key));
        parts.join("+")
    }

    /// The binding a key press records in Settings, or `None` for a press that
    /// cannot be bound (Escape, a bare modifier).
    pub(super) fn from_keystroke(ks: &Keystroke) -> Option<Self> {
        let m = &ks.modifiers;
        if UNBINDABLE.contains(&ks.key.to_ascii_lowercase().as_str()) {
            return None;
        }
        // A symbol typed without Ctrl/Alt/Super is stored as the symbol itself, so
        // `#` stays `#` whichever key and Shift state the keyboard layout needs for it.
        if !m.control && !m.alt && !m.platform
            && let Some(ch) = ks.key_char.as_deref()
            && is_symbol(ch)
        {
            return Self::parse(ch);
        }
        Some(Self {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
            platform: m.platform,
            key: ks.key.to_ascii_lowercase(),
        })
    }

    pub(super) fn matches(&self, ks: &Keystroke) -> bool {
        let m = &ks.modifiers;
        if m.control == self.ctrl
            && m.alt == self.alt
            && m.platform == self.platform
            && m.shift == self.shift
            && ks.key.eq_ignore_ascii_case(&self.key)
        {
            return true;
        }
        // Symbols match on the character typed, with any Shift state.
        !self.ctrl
            && !self.alt
            && !self.platform
            && !m.control
            && !m.alt
            && !m.platform
            && is_symbol(&self.key)
            && ks.key_char.as_deref() == Some(self.key.as_str())
    }

    /// A bare letter, digit, symbol or Space (Shift allowed): a key that also types
    /// text. These are what `single_key_shortcuts = false` turns off.
    pub(super) fn is_single_key(&self) -> bool {
        !self.ctrl
            && !self.alt
            && !self.platform
            && (self.key.chars().count() == 1 || self.key == "space")
    }
}

/// One printable character that is not a letter or digit.
fn is_symbol(text: &str) -> bool {
    let mut chars = text.chars();
    matches!((chars.next(), chars.next()), (Some(c), None)
        if !c.is_alphanumeric() && !c.is_whitespace() && !c.is_control())
}

fn display_key(key: &str) -> String {
    match key {
        "escape" => "Esc".to_string(),
        "pageup" => "PgUp".to_string(),
        "pagedown" => "PgDn".to_string(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => {
            let mut chars = k.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        }
    }
}

/// The keys in effect: defaults merged with the user's overrides.
#[derive(Debug, Clone)]
pub(super) struct Keymap {
    single_key: bool,
    bindings: BTreeMap<Command, Vec<KeyBinding>>,
}

impl Keymap {
    /// Builds the keymap from config. The second value lists overrides that could
    /// not be read (unknown command ids, unparsable keys), for a status message.
    pub(super) fn from_config(config: &AppConfig) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut bindings: BTreeMap<Command, Vec<KeyBinding>> =
            Command::ALL.iter().map(|&c| (c, c.defaults())).collect();
        for (id, keys) in &config.shortcuts {
            let Some(cmd) = Command::ALL.iter().copied().find(|c| c.id() == id) else {
                problems.push(format!("unknown shortcut \"{id}\""));
                continue;
            };
            let mut parsed = Vec::new();
            for key in keys {
                match KeyBinding::parse(key) {
                    Some(b) if !parsed.contains(&b) => parsed.push(b),
                    Some(_) => {}
                    None => problems.push(format!("{id}: cannot use key \"{key}\"")),
                }
            }
            bindings.insert(cmd, parsed);
        }
        (
            Self {
                single_key: config.single_key_shortcuts,
                bindings,
            },
            problems,
        )
    }

    pub(super) fn single_key_enabled(&self) -> bool {
        self.single_key
    }

    /// Every key bound to `cmd`, including single keys while they are turned off.
    pub(super) fn bindings(&self, cmd: Command) -> &[KeyBinding] {
        self.bindings.get(&cmd).map(Vec::as_slice).unwrap_or(&[])
    }

    pub(super) fn is_active(&self, binding: &KeyBinding) -> bool {
        self.single_key || !binding.is_single_key()
    }

    /// The command `ks` runs in `scope`. While `typing` (a text field has focus),
    /// single-key bindings never match.
    pub(super) fn lookup(&self, ks: &Keystroke, scope: Scope, typing: bool) -> Option<Command> {
        Command::ALL
            .iter()
            .copied()
            .filter(|c| c.scope() == scope)
            .find(|&c| {
                self.bindings(c).iter().any(|b| {
                    self.is_active(b) && !(typing && b.is_single_key()) && b.matches(ks)
                })
            })
    }

    /// Keycap text for the first key that currently runs `cmd`, if any.
    pub(super) fn hint(&self, cmd: Command) -> Option<SharedString> {
        self.bindings(cmd)
            .iter()
            .find(|b| self.is_active(b))
            .map(|b| b.display().into())
    }

    /// The command other than `except` that `binding` is bound to.
    pub(super) fn owner_of(&self, binding: &KeyBinding, except: Command) -> Option<Command> {
        Command::ALL
            .iter()
            .copied()
            .filter(|&c| c != except)
            .find(|&c| self.bindings(c).contains(binding))
    }

    pub(super) fn is_default(&self, cmd: Command) -> bool {
        self.bindings(cmd) == cmd.defaults().as_slice()
    }

    pub(super) fn all_default(&self) -> bool {
        Command::ALL.iter().all(|&c| self.is_default(c))
    }
}

/// Stores `keys` for `cmd` in the config: an override when they differ from the
/// defaults, nothing when they match.
pub(super) fn store_bindings(config: &mut AppConfig, cmd: Command, keys: &[KeyBinding]) {
    if keys == cmd.defaults().as_slice() {
        config.shortcuts.remove(cmd.id());
    } else {
        config.shortcuts.insert(
            cmd.id().to_string(),
            keys.iter().map(KeyBinding::unparse).collect(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn ks(key: &str, key_char: Option<&str>, mods: Modifiers) -> Keystroke {
        Keystroke {
            modifiers: mods,
            key: key.to_string(),
            key_char: key_char.map(str::to_string),
        }
    }

    fn plain(key: &str) -> Keystroke {
        ks(key, Some(key), Modifiers::default())
    }

    fn shift() -> Modifiers {
        Modifiers {
            shift: true,
            ..Default::default()
        }
    }

    fn ctrl() -> Modifiers {
        Modifiers {
            control: true,
            ..Default::default()
        }
    }

    #[test]
    fn defaults_parse_and_do_not_collide() {
        let (map, problems) = Keymap::from_config(&AppConfig::default());
        assert!(problems.is_empty(), "{problems:?}");
        let mut seen = Vec::new();
        for cmd in Command::ALL {
            for b in map.bindings(cmd) {
                // Bare keys type text, so only the mail list (never a text field) may have them.
                assert!(
                    !b.is_single_key() || cmd.scope() == Scope::List,
                    "{cmd:?} has single-key default {}",
                    b.unparse()
                );
                assert!(!seen.contains(b), "{} bound twice", b.unparse());
                seen.push(b.clone());
            }
        }
        assert_eq!(map.hint(Command::Compose), Some("Ctrl+N".into()));
        assert_eq!(map.hint(Command::Reply), Some("Ctrl+R".into()));
        assert_eq!(map.hint(Command::ReplyAll), Some("Ctrl+Shift+R".into()));
        assert_eq!(map.hint(Command::ExpandReply), Some("Ctrl+Shift+E".into()));
        assert_eq!(map.hint(Command::Search), Some("Ctrl+Shift+F".into()));
        assert_eq!(map.hint(Command::FindInMessage), Some("Ctrl+F".into()));
        assert_eq!(map.hint(Command::Sync), Some("F5".into()));
        assert_eq!(map.hint(Command::Delete), Some("Delete".into()));
        assert_eq!(map.hint(Command::CommandPalette), Some("Ctrl+K".into()));
        assert_eq!(map.hint(Command::ZoomIn), Some("Ctrl+=".into()));
        assert_eq!(map.hint(Command::ZoomOut), Some("Ctrl+-".into()));
        assert_eq!(map.hint(Command::ZoomReset), Some("Ctrl+0".into()));
        assert_eq!(map.lookup(&ks("=", None, ctrl()), Scope::Global, false), Some(Command::ZoomIn));
        assert_eq!(map.lookup(&ks("+", Some("+"), ctrl()), Scope::Global, false), Some(Command::ZoomIn));
        // Ctrl+Shift+= produces '+' with shift held when using GPUI Keystroke.
        let mut ctrl_shift = ctrl();
        ctrl_shift.shift = true;
        assert_eq!(map.lookup(&ks("+", None, ctrl_shift), Scope::Global, false), Some(Command::ZoomIn));
        assert_eq!(map.lookup(&ks("-", None, ctrl()), Scope::Global, false), Some(Command::ZoomOut));
        assert_eq!(map.lookup(&ks("0", None, ctrl()), Scope::Global, false), Some(Command::ZoomReset));
        assert!(map.bindings(Command::ToggleTheme).is_empty());
        assert_eq!(map.lookup(&ks("t", None, ctrl()), Scope::Global, false), None);
        assert_eq!(map.lookup(&ks("t", None, ctrl()), Scope::Global, true), None);

        let ids: std::collections::HashSet<_> = Command::ALL.iter().map(|c| c.id()).collect();
        assert_eq!(ids.len(), Command::ALL.len());
    }

    #[test]
    fn the_triage_and_reading_keys_are_bound() {
        let (map, problems) = Keymap::from_config(&AppConfig::default());
        assert!(problems.is_empty(), "{problems:?}");
        let list = |key: &Keystroke| map.lookup(key, Scope::List, false);
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        assert_eq!(list(&plain("e")), Some(Command::Archive));
        assert_eq!(list(&plain("a")), Some(Command::Archive));
        assert_eq!(list(&ks("e", None, ctrl())), Some(Command::Archive));
        assert_eq!(list(&plain("s")), Some(Command::ToggleFlag));
        assert_eq!(list(&plain("u")), Some(Command::ToggleUnread));
        assert_eq!(list(&plain("r")), Some(Command::Reply));
        assert_eq!(list(&ks("r", Some("R"), shift())), Some(Command::ReplyAll));
        assert_eq!(list(&plain("f")), Some(Command::Forward));
        assert_eq!(list(&plain("v")), Some(Command::MoveTo));
        assert_eq!(list(&ks("1", Some("!"), shift())), Some(Command::ReportSpam));
        assert_eq!(list(&ks("j", Some("J"), shift())), Some(Command::ReportSpam));
        assert_eq!(list(&ks("3", Some("#"), shift())), Some(Command::Delete));
        assert_eq!(list(&plain("backspace")), Some(Command::Delete));
        assert_eq!(list(&ks("z", None, ctrl())), Some(Command::Undo));
        assert_eq!(list(&plain("z")), Some(Command::Undo));
        assert_eq!(list(&plain("j")), Some(Command::NextThread));
        assert_eq!(list(&plain("k")), Some(Command::PreviousThread));
        assert_eq!(list(&plain("n")), Some(Command::NextMessage));
        assert_eq!(list(&ks("down", None, alt)), Some(Command::NextMessage));
        assert_eq!(list(&plain("p")), Some(Command::PreviousMessage));
        assert_eq!(list(&plain("space")), Some(Command::ReadNext));
        assert_eq!(list(&ks("space", Some(" "), shift())), Some(Command::ScrollPageUp));
        assert_eq!(list(&plain("pagedown")), Some(Command::ScrollPageDown));
        assert_eq!(list(&plain("pageup")), Some(Command::ScrollPageUp));
        assert_eq!(list(&plain("home")), Some(Command::ScrollTop));
        assert_eq!(list(&plain("end")), Some(Command::ScrollBottom));
        // Bare keys never match while a text field has focus, and the switch turns
        // them off while Ctrl, Alt and navigation keys carry on.
        for key in ["e", "r", "z", "n", "space"] {
            assert_eq!(map.lookup(&plain(key), Scope::List, true), None, "{key}");
        }
        let mut cfg = AppConfig::default();
        cfg.single_key_shortcuts = false;
        let (off, _) = Keymap::from_config(&cfg);
        let list = |key: &Keystroke| off.lookup(key, Scope::List, false);
        assert_eq!(list(&plain("e")), None);
        assert_eq!(list(&plain("space")), None);
        assert_eq!(list(&ks("z", None, ctrl())), Some(Command::Undo));
        assert_eq!(list(&ks("e", None, ctrl())), Some(Command::Archive));
        assert_eq!(list(&plain("pagedown")), Some(Command::ScrollPageDown));
        assert_eq!(list(&ks("down", None, alt)), Some(Command::NextMessage));
    }

    #[test]
    fn the_selection_keys_are_bound() {
        let (map, problems) = Keymap::from_config(&AppConfig::default());
        assert!(problems.is_empty(), "{problems:?}");
        let list = |key: &Keystroke| map.lookup(key, Scope::List, false);
        assert_eq!(list(&plain("x")), Some(Command::ToggleSelection));
        assert_eq!(list(&ks("a", None, ctrl())), Some(Command::SelectAll));
        assert_eq!(list(&ks("down", None, shift())), Some(Command::ExtendSelectionDown));
        assert_eq!(list(&ks("up", None, shift())), Some(Command::ExtendSelectionUp));
        assert_eq!(list(&plain("down")), Some(Command::NextThread));
        assert_eq!(list(&plain("up")), Some(Command::PreviousThread));
        assert_eq!(map.lookup(&plain("x"), Scope::List, true), None);
        let ids: Vec<_> = Command::ALL.iter().rev().take(4).map(|c| c.id()).collect();
        assert_eq!(
            ids,
            ["extend_selection_up", "extend_selection_down", "toggle_selection", "select_all"]
        );
    }

    /// Every default key reaches its own command: no other command in its scope,
    /// nor a Global one (those are looked up first), takes it, symbols included.
    #[test]
    fn default_keys_do_not_collide_within_a_scope() {
        let (map, _) = Keymap::from_config(&AppConfig::default());
        for cmd in Command::ALL {
            for b in map.bindings(cmd) {
                let key = ks(
                    &b.key,
                    is_symbol(&b.key).then_some(b.key.as_str()),
                    Modifiers {
                        control: b.ctrl,
                        alt: b.alt,
                        shift: b.shift,
                        platform: b.platform,
                        ..Default::default()
                    },
                );
                let found = map
                    .lookup(&key, Scope::Global, false)
                    .or_else(|| map.lookup(&key, Scope::List, false));
                assert_eq!(found, Some(cmd), "{} runs {found:?}", b.unparse());
            }
        }
    }

    #[test]
    fn parse_accepts_both_separators_and_round_trips() {
        let b = KeyBinding::parse("Ctrl+Shift+K").unwrap();
        assert_eq!(b.unparse(), "ctrl-shift-k");
        assert_eq!(b.display(), "Ctrl+Shift+K");
        assert_eq!(KeyBinding::parse(&b.unparse()), Some(b));

        assert_eq!(KeyBinding::parse("A").unwrap().unparse(), "shift-a");
        assert_eq!(KeyBinding::parse("ctrl--").unwrap().unparse(), "ctrl--");
        assert_eq!(KeyBinding::parse("ctrl-+").unwrap().unparse(), "ctrl-+");
        assert_eq!(KeyBinding::parse("-").unwrap().unparse(), "-");
        assert_eq!(KeyBinding::parse("Delete").unwrap().display(), "Delete");
        assert_eq!(KeyBinding::parse("ctrl-,").unwrap().display(), "Ctrl+,");
        assert_eq!(KeyBinding::parse("escape"), None);
        assert_eq!(KeyBinding::parse("shift"), None);
        assert_eq!(KeyBinding::parse(""), None);
    }

    #[test]
    fn letters_need_the_exact_shift_state() {
        let r = KeyBinding::parse("r").unwrap();
        let shift_r = KeyBinding::parse("shift-r").unwrap();
        let press = plain("r");
        let shifted = ks("r", Some("R"), shift());
        assert!(r.matches(&press) && !r.matches(&shifted));
        assert!(shift_r.matches(&shifted) && !shift_r.matches(&press));
        assert!(!r.matches(&ks("r", None, ctrl())));
    }

    #[test]
    fn symbols_match_the_typed_character() {
        let hash = KeyBinding::parse("#").unwrap();
        // US layout: Shift+3 types '#'.
        assert!(hash.matches(&ks("3", Some("#"), shift())));
        assert!(hash.matches(&ks("#", Some("#"), shift())));
        assert!(!hash.matches(&plain("3")));
        let three = KeyBinding::parse("3").unwrap();
        assert!(!three.matches(&ks("3", Some("#"), shift())));
        assert!(!hash.matches(&ks("3", Some("#"), ctrl())));
    }

    #[test]
    fn recording_keeps_symbols_and_combinations() {
        let rec = |k: Keystroke| KeyBinding::from_keystroke(&k).map(|b| b.unparse());
        assert_eq!(rec(ks("3", Some("#"), shift())).as_deref(), Some("#"));
        assert_eq!(rec(ks("a", Some("A"), shift())).as_deref(), Some("shift-a"));
        assert_eq!(rec(ks("k", None, ctrl())).as_deref(), Some("ctrl-k"));
        assert_eq!(rec(plain("down")).as_deref(), Some("down"));
        assert_eq!(rec(plain("escape")), None);
        assert_eq!(rec(ks("shift", None, shift())), None);
    }

    #[test]
    fn overrides_replace_defaults_and_empty_lists_disable() {
        let mut cfg = AppConfig::default();
        cfg.shortcuts
            .insert("archive".into(), vec!["y".into(), "ctrl-e".into()]);
        cfg.shortcuts.insert("delete".into(), Vec::new());
        cfg.shortcuts.insert("nonsense".into(), vec!["x".into()]);
        cfg.shortcuts.insert("sync".into(), vec!["escape".into()]);
        let (map, problems) = Keymap::from_config(&cfg);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert_eq!(map.lookup(&plain("y"), Scope::List, false), Some(Command::Archive));
        assert_eq!(
            map.lookup(&ks("e", None, ctrl()), Scope::List, false),
            Some(Command::Archive)
        );
        assert_eq!(map.lookup(&plain("e"), Scope::List, false), None);
        assert_eq!(map.lookup(&plain("delete"), Scope::List, false), None);
        assert_eq!(map.hint(Command::Delete), None);
        assert!(map.bindings(Command::Sync).is_empty());
    }

    #[test]
    fn single_key_switch_and_typing_leave_combinations_working() {
        let mut cfg = AppConfig::default();
        cfg.single_key_shortcuts = false;
        cfg.shortcuts.insert("toggle_theme".into(), vec!["t".into()]);
        cfg.shortcuts.insert("archive".into(), vec!["e".into()]);
        let (map, _) = Keymap::from_config(&cfg);
        assert_eq!(map.lookup(&plain("e"), Scope::List, false), None);
        assert_eq!(
            map.lookup(&plain("down"), Scope::List, false),
            Some(Command::NextThread)
        );
        assert_eq!(map.lookup(&plain("f5"), Scope::List, false), Some(Command::Sync));
        assert_eq!(map.lookup(&plain("delete"), Scope::List, false), Some(Command::Delete));
        assert_eq!(map.hint(Command::NextThread), Some("Down".into()));
        assert_eq!(map.lookup(&plain("t"), Scope::Global, false), None);

        cfg.single_key_shortcuts = true;
        let (map, _) = Keymap::from_config(&cfg);
        assert_eq!(
            map.lookup(&plain("t"), Scope::Global, false),
            Some(Command::ToggleTheme)
        );
        assert_eq!(map.lookup(&plain("t"), Scope::Global, true), None);
        assert_eq!(
            map.lookup(&ks("k", None, ctrl()), Scope::Global, true),
            Some(Command::CommandPalette)
        );
        // List keys never match in the global scope.
        assert_eq!(map.lookup(&plain("e"), Scope::Global, false), None);
        assert_eq!(map.lookup(&plain("e"), Scope::List, false), Some(Command::Archive));
    }

    #[test]
    fn storing_defaults_removes_the_override() {
        let mut cfg = AppConfig::default();
        let y = KeyBinding::parse("y").unwrap();
        store_bindings(&mut cfg, Command::Archive, std::slice::from_ref(&y));
        assert_eq!(cfg.shortcuts.get("archive"), Some(&vec!["y".to_string()]));
        let (map, _) = Keymap::from_config(&cfg);
        assert!(!map.is_default(Command::Archive) && !map.all_default());
        assert_eq!(map.owner_of(&y, Command::Reply), Some(Command::Archive));

        store_bindings(&mut cfg, Command::Archive, &Command::Archive.defaults());
        assert!(cfg.shortcuts.is_empty());
        assert!(Keymap::from_config(&cfg).0.all_default());
    }
}
