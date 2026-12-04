mod account_edit;
mod account_problems;
mod avatars;
mod cache_open;
mod composer;
mod context_menu;
mod drafts;
mod drawer_folders;
mod empty_folder;
mod find;
mod folders;
mod identities;
mod image_attachments;
mod image_viewer;
mod ime;
mod invite;
mod keyboard;
mod later;
mod links;
mod mobile;
mod motion;
mod moving;
mod notices;
mod notification_text;
mod offline;
mod outbox;
mod suggest;
mod panes;
mod paste_image;
mod phone_compose;
mod plain_select;
mod print;
mod quotes;
mod recipients;
mod reply_to;
mod search;
mod selection;
mod send_checks;
mod shortcuts;
mod snooze;
mod source;
mod swipe;
mod times;
mod title;
mod unsubscribe;

use mobile::{
    MOBILE_BREAKPOINT_WIDTH, MOBILE_TOP_BAR_HEIGHT, SafeInsets, UiTransition,
    responsive_modal_width, sync_soft_keyboard, sync_system_bars,
};
use panes::LayoutClass;

use crate::background::run_blocking;
use crate::new_mail::NewMailTracker;
use crate::html_view::{
    BlitzHtmlView, HtmlPalette, HtmlRenderOptions, HtmlViewCache, HtmlViewEvent, HtmlViewKey,
};
use context_menu::{ContextMenuExt, ContextMenuState, ContextTarget};
use avatars::Avatar;
use drafts::{ComposeKind, PendingSend, StashedReply, Unsent};
use empty_folder::PurgeRequest;
use moving::{DragGhost, ThreadDrag};
use send_checks::{SendCheck, SendCheckTarget};
use shortcuts::{Command, KeyBinding, Keymap, Scope};
use filament_ui::{
    BUTTON_LINE_HEIGHT, BrailleField, BrailleMask, BrailleMode, BraillePattern, ButtonVariant,
    DEFAULT_ZOOM_PERCENT, DragEnd, FONT_SANS, FieldSlot, FilamentTheme, ICON_SIZE, Icon,
    InputKeyOutcome, MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT, MarkdownEditor, MarkdownFormat,
    NoticeKind,
    SCROLLBAR_SIZE, SPINNER_FRAME_COUNT, SelectableText, StatusKind, TextBuffer, ThemeMode,
    ThemePreference, ZOOM_STEP_PERCENT, canonical_key, clamp_zoom_percent, clamped_scroll_offset,
    fl_button, fl_button_with_icon, fl_chip, fl_divider_h, fl_icon,
    fl_icon_button, fl_icon_button_hover, fl_icon_button_untipped,
    fl_icon_button_untipped_hover, fl_kbd, fl_notice, fl_notice_stacked, fl_panel, fl_scrollbar,
    fl_spinner, fl_square_button, fl_status_square, fl_tooltip, fl_window_maximize_glyph,
    fl_yscroll, fl_yscroll_max, fl_yscroll_overlay, sticky_header_translate,
};
use filament_ui::{FieldState, FlControl, FlField, FlFocusRoot};
use gpui::{
    AnyElement, Bounds, ClickEvent, ClipboardItem, Context, CursorStyle, Decorations,
    DispatchPhase, Entity, ExternalPaths, FocusHandle, FontWeight, HitboxBehavior, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PathPromptOptions,
    Pixels, Point, Render, ResizeEdge, ScrollHandle, ScrollStrategy, SharedString, Size,
    UniformListScrollHandle, WeakEntity, Window, WindowAppearance, WindowBounds,
    WindowControlArea, canvas, div, point, prelude::*, px, rgb, uniform_list,
};
use futures::StreamExt;
use mail_core::autoconfig;
use mail_core::imap_smtp::{SentMessage, SyncReport};
use mail_core::imap_worker::group_by_mailbox;
use mail_core::{
    Account, AccountConfig, AccountStatus, Address, AppConfig, AuthConfig, BodyBlock, EventSink,
    FilterMode, FolderRole, FolderSelection, ImapCommand, ImapWorker, InboxWatcher, MailDb,
    MailStore, MailboxInfo, Message, PaneState, ProviderKind, ReplyCompose, SendDraft, WindowState,
    WorkerEvent,
    account_problem, human_size_bytes, imap_smtp, mock, oauth, secrets,
};
use md_core::{SpellChecker, email_html};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Recently displayed HTML message views kept alive (besides the displayed
/// thread's), so going back and forth between threads is instant.
const HTML_VIEW_CACHE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveInput {
    None,
    Search,
    QuickReply,
    Palette,
    ComposeTo,
    ComposeCc,
    ComposeBcc,
    ComposeSubject,
    ComposeBody,
    AddDisplayName,
    AddEmail,
    AddPassword,
    AddClientId,
    AddImapHost,
    AddSmtpHost,
    SettingsDisplayName,
    SettingsSignature,
    /// A field of the alias form in Settings → Accounts.
    Identity(identities::IdentityField),
    Find,
    FolderName,
    /// The filter box of the Move to dialog.
    MoveFilter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Accounts,
    Appearance,
    Reading,
    Writing,
    Desktop,
    Shortcuts,
    Sync,
}

impl SettingsTab {
    const ALL: [Self; 7] = [
        Self::Accounts,
        Self::Appearance,
        Self::Reading,
        Self::Writing,
        Self::Desktop,
        Self::Shortcuts,
        Self::Sync,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Accounts => "Accounts",
            Self::Appearance => "Appearance",
            Self::Reading => "Reading",
            Self::Writing => "Writing",
            Self::Desktop => "Desktop",
            Self::Shortcuts => "Shortcuts",
            Self::Sync => "Sync",
        }
    }
}

struct PaletteCommand {
    label: &'static str,
    command: Command,
}

/// Command palette entries. Their keycaps come from the keymap.
const PALETTE_COMMANDS: &[PaletteCommand] = &[
    PaletteCommand {
        label: "Compose new message",
        command: Command::Compose,
    },
    PaletteCommand {
        label: "Expand reply / back to reply",
        command: Command::ExpandReply,
    },
    PaletteCommand {
        label: "Choose the address to send from",
        command: Command::ChooseFrom,
    },
    PaletteCommand {
        label: "Find in conversation",
        command: Command::FindInMessage,
    },
    PaletteCommand {
        label: "Print conversation",
        command: Command::Print,
    },
    PaletteCommand {
        label: "Save conversation as PDF",
        command: Command::SavePdf,
    },
    PaletteCommand {
        label: "Close open conversation",
        command: Command::Close,
    },
    PaletteCommand {
        label: "Open settings",
        command: Command::Settings,
    },
    PaletteCommand {
        label: "Add mail account",
        command: Command::AddAccount,
    },
    PaletteCommand {
        label: "Sync all accounts",
        command: Command::Sync,
    },
    PaletteCommand {
        label: "Toggle Dark / Light theme",
        command: Command::ToggleTheme,
    },
    PaletteCommand {
        label: "Increase text size",
        command: Command::ZoomIn,
    },
    PaletteCommand {
        label: "Decrease text size",
        command: Command::ZoomOut,
    },
    PaletteCommand {
        label: "Reset text size",
        command: Command::ZoomReset,
    },
    PaletteCommand {
        label: "Show / hide folder list",
        command: Command::ToggleSidebar,
    },
    PaletteCommand {
        label: "Toggle Rich HTML / Plain reader",
        command: Command::ToggleHtml,
    },
    PaletteCommand {
        label: "Show / hide quoted text",
        command: Command::ToggleQuotedText,
    },
    PaletteCommand {
        label: "Filter: All conversations",
        command: Command::FilterAll,
    },
    PaletteCommand {
        label: "Filter: Unread only",
        command: Command::FilterUnread,
    },
    PaletteCommand {
        label: "Filter: Flagged only",
        command: Command::FilterFlagged,
    },
    PaletteCommand {
        label: "Archive selected conversation",
        command: Command::Archive,
    },
    PaletteCommand {
        label: "Toggle flag on selected conversation",
        command: Command::ToggleFlag,
    },
    PaletteCommand {
        label: "Snooze selected conversation…",
        command: Command::Snooze,
    },
    PaletteCommand {
        label: "Send later…",
        command: Command::SendLater,
    },
    PaletteCommand {
        label: "Toggle unread on selected conversation",
        command: Command::ToggleUnread,
    },
    PaletteCommand {
        label: "Export message for bug report",
        command: Command::ExportBugReport,
    },
    PaletteCommand {
        label: "Quit Filament Mail",
        command: Command::Quit,
    },
    PaletteCommand {
        label: "Undo last action",
        command: Command::Undo,
    },
    PaletteCommand {
        label: "Move conversation to folder…",
        command: Command::MoveTo,
    },
    PaletteCommand {
        label: "Report spam / Not spam",
        command: Command::ReportSpam,
    },
    PaletteCommand {
        label: "Next message in conversation",
        command: Command::NextMessage,
    },
    PaletteCommand {
        label: "Previous message in conversation",
        command: Command::PreviousMessage,
    },
    PaletteCommand {
        label: "Select all conversations",
        command: Command::SelectAll,
    },
    PaletteCommand {
        label: "Select / deselect conversation",
        command: Command::ToggleSelection,
    },
];

/// A quiet full sync (every folder) runs this often; INBOX changes arrive
/// sooner through the per-account IDLE watchers.
const FULL_SYNC_EVERY: Duration = Duration::from_secs(10 * 60);
/// Messages fetched per mailbox each time the thread list reaches its end.
const OLDER_BATCH: usize = 50;

/// Typing pauses this long before the query goes to the server.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(450);

/// The empty-state field shows a different animation after being out of view (a
/// conversation or dialog open) for at least this long.
const FIELD_CYCLE_AFTER: Duration = Duration::from_secs(60);

/// What a server search ran for. Results only count while the search box,
/// account, folder and scope still match.
#[derive(Debug, Clone, PartialEq)]
struct SearchKey {
    query: String,
    account: Option<String>,
    selection: FolderSelection,
    scope: search::SearchScope,
}

/// One server mailbox a search went through.
#[derive(Debug, Clone)]
struct SearchedMailbox {
    account_id: String,
    mailbox: String,
    role: FolderRole,
    /// Every match on the server, newest first.
    uids: Vec<u32>,
    /// How many of `uids` are downloaded and listed.
    shown: usize,
}

/// The server half of the current search.
#[derive(Debug, Clone)]
struct ServerSearch {
    key: SearchKey,
    mailboxes: Vec<SearchedMailbox>,
    loading: bool,
    error: Option<String>,
    /// The error came from loading more matches, so retrying loads more
    /// instead of searching again.
    more_failed: bool,
}

/// What a sync covers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SyncScope {
    /// Every folder of every account.
    All,
    /// One account's INBOX, after its watcher saw a change.
    Inbox(String),
}

/// Syncs requested while another was running; started when it finishes.
#[derive(Debug, Default)]
struct PendingSyncs {
    all: bool,
    inboxes: Vec<String>,
    /// The user asked for one of them (show the spinner and the summary).
    visible: bool,
}

/// The last row of the thread list, for folders backed by server mailboxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListFooter {
    /// Older mail may be on the server; scrolling here fetches it.
    More,
    Loading,
    /// The last fetch failed; click to retry.
    Failed,
    /// Everything on the server is cached.
    Start,
    /// The query has not gone to the server yet; click to send it.
    SearchIdle,
    SearchLoading,
    /// The server has more matches than are downloaded; click for the next page.
    SearchMore,
    /// The server search failed; click to retry.
    SearchFailed,
    /// Every server match is listed.
    SearchDone,
}

/// Close-button hover and pressed fills: the red window managers use.
const CLOSE_HOVER_BG: u32 = 0xe81123;
const CLOSE_PRESSED_BG: u32 = 0xf1707a;

/// Height of the custom title bar. Dialogs leave this strip draggable.
const TITLEBAR_HEIGHT: f32 = 44.0;
/// Window size on first launch, before any size has been saved.
const DEFAULT_WINDOW_SIZE: (f32, f32) = (1360.0, 860.0);
/// Smallest window: the phone layout's, so a window can be as narrow as a phone,
/// share half of a small screen, or be tiled.
pub const MIN_WINDOW_SIZE: (f32, f32) = (
    mail_core::ui_state::MIN_WINDOW_WIDTH,
    mail_core::ui_state::MIN_WINDOW_HEIGHT,
);

/// Top edge of a modal dialog. Dialogs hang from a fixed line instead of being
/// centered, so a dialog that grows (a provider notice, Cc fields, another
/// settings tab) extends downward and its tabs and buttons stay put.
/// The field after (or, going back, before) `current` in `order`, wrapping around. A
/// field outside the order starts at its first (or last) one.
fn step_in_order(order: &[ActiveInput], current: ActiveInput, forward: bool) -> ActiveInput {
    let n = order.len();
    match order.iter().position(|i| *i == current) {
        Some(at) if forward => order[(at + 1) % n],
        Some(at) => order[(at + n - 1) % n],
        None if forward => order[0],
        None => order[n - 1],
    }
}

fn dialog_top(viewport_h: Pixels) -> Pixels {
    (viewport_h * 0.1).clamp(px(TITLEBAR_HEIGHT + 12.0), px(96.0))
}

/// Tallest scrolling body a dialog can have when its header, footer and other
/// fixed rows (`chrome`) take the rest, keeping a margin under the dialog.
fn dialog_body_max(viewport_h: Pixels, chrome: f32, min: f32) -> Pixels {
    (viewport_h - dialog_top(viewport_h) - px(chrome + 24.0)).max(px(min))
}

/// How long a confirmation toast stays. Progress ("Syncing…") stays longer, since its
/// result usually replaces it; a toast with Undo stays long enough to reach for it.
fn toast_ttl(text: &str, undo: bool) -> Duration {
    if undo {
        UNDO_WINDOW
    } else if text.ends_with('…') {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(6)
    }
}

/// How long Undo is offered after an action. Archive and delete wait this long
/// before the server hears about them, so undoing only has to restore the cache.
const UNDO_WINDOW: Duration = Duration::from_secs(8);
/// Toasts shown at once; the oldest goes when another arrives.
const MAX_TOASTS: usize = 3;

/// Where a failure is shown: a banner at the top of the pane it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ErrorScope {
    /// The whole window (settings that could not be loaded).
    App,
    /// The thread list: sync, search and folder problems.
    List,
    /// The reading pane: sending a reply, attachments, exports.
    Reader,
    /// The composer.
    Compose,
    /// A modal dialog is open; the message floats above it.
    Dialog,
}

#[derive(Clone, Debug)]
struct PaneError {
    scope: ErrorScope,
    text: String,
    /// Shown whole: a tap on a long message lifts its three-line clamp.
    expanded: bool,
}

/// What clicking Undo does.
enum UndoAction {
    /// Archive or delete: the cache is put back and the held server move dropped.
    Move {
        thread_id: String,
        rows: Vec<mail_core::RowState>,
        /// The server commands, sent when the window passes.
        held: Vec<(String, ImapCommand)>,
        /// The conversation as it was, for the sample inbox (which has no cache).
        snapshot: Option<Box<mail_core::Thread>>,
    },
    /// Flag or read state: set back to what it was.
    Flags {
        thread_id: String,
        unread: bool,
        flagged: bool,
    },
    /// A sent message still held back: it returns to where it was written.
    Send { id: u64 },
    /// A message put away by Back (or discarded) on a phone: it opens again.
    ReopenCompose(Box<ComposeSnapshot>),
    /// Several at once (a bulk action): all are undone together.
    Many(Vec<UndoAction>),
    /// An address forgotten from the recipient suggestions: suggested again.
    ForgetAddress(String),
    /// Snoozed or unsnoozed: each conversation's snooze as it was (`None`: none).
    Snooze(Vec<(String, Option<i64>)>),
}

impl UndoAction {
    /// Takes the held server commands out of this action (and any it holds).
    fn take_held(&mut self, out: &mut Vec<(String, ImapCommand)>) {
        match self {
            Self::Move { held, .. } => out.append(held),
            Self::Many(all) => all.iter_mut().for_each(|a| a.take_held(out)),
            _ => {}
        }
    }
}

struct Toast {
    id: u64,
    text: String,
    set_at: Instant,
    ttl: Duration,
    undo: Option<UndoAction>,
    /// An expiry timer is already running for it.
    scheduled: bool,
}

impl Toast {
    fn new(id: u64, text: String, undo: Option<UndoAction>) -> Self {
        Self {
            id,
            ttl: toast_ttl(&text, undo.is_some()),
            text,
            set_at: Instant::now(),
            undo,
            scheduled: false,
        }
    }

    fn expired(&self) -> bool {
        self.set_at.elapsed() >= self.ttl
    }
}

/// The dividers between panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pane {
    Rail,
    List,
}

/// A divider being dragged: the pane to its left, the pointer's x and the pane's
/// width when the drag started.
#[derive(Clone, Copy, Debug)]
struct PaneDrag {
    pane: Pane,
    start_x: f32,
    start_width: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FolderDialogKind {
    /// A new folder inside `parent` (a mailbox name), or at the top level.
    Create { parent: Option<String> },
    Rename { mailbox: String },
    Delete { mailbox: String },
}

/// The create / rename / delete folder dialog.
#[derive(Clone, Debug)]
struct FolderDialog {
    kind: FolderDialogKind,
    account_id: String,
    error: Option<String>,
}

enum SourceState {
    Loading,
    Loaded(Entity<SelectableText>),
    Failed(String),
}

/// "View source" for one message.
struct SourceView {
    message_id: String,
    subject: String,
    state: SourceState,
    /// The whole source, for Copy (the view shows a truncated head).
    text: String,
}

/// A composer field a send error points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposeField {
    To,
    Cc,
    Bcc,
    Body,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ComposeError {
    /// The field to fix, or `None` for a failure that belongs to the whole message
    /// (the server refused it).
    field: Option<ComposeField>,
    message: String,
}

impl ComposeError {
    fn field(field: ComposeField, message: impl Into<String>) -> Self {
        Self {
            field: Some(field),
            message: message.into(),
        }
    }
}

/// Total outgoing attachment size above which we show a soft warning
/// (many providers cap messages at 25 MB, and base64 adds ~33% overhead).
const ATTACHMENT_WARN_BYTES: u64 = 25 * 1024 * 1024;

/// Checks a message before it goes to SMTP: someone to send to, addresses that
/// parse, and either body text or at least one attachment.
fn validate_compose(
    to: &str,
    cc: &str,
    bcc: &str,
    body: &str,
    has_attachments: bool,
) -> Result<(), ComposeError> {
    if to.trim().is_empty() {
        return Err(ComposeError::field(ComposeField::To, "Add at least one recipient."));
    }
    for (field, raw) in [
        (ComposeField::To, to),
        (ComposeField::Cc, cc),
        (ComposeField::Bcc, bcc),
    ] {
        let bad = imap_smtp::invalid_recipients(raw);
        match bad.as_slice() {
            [] => {}
            [one] => {
                return Err(ComposeError::field(
                    field,
                    format!("\u{201c}{one}\u{201d} is not an email address."),
                ));
            }
            [first, rest @ ..] => {
                return Err(ComposeError::field(
                    field,
                    format!(
                        "\u{201c}{first}\u{201d} and {} more are not email addresses.",
                        rest.len()
                    ),
                ));
            }
        }
    }
    if body.trim().is_empty() && !has_attachments {
        return Err(ComposeError::field(
            ComposeField::Body,
            "Write a message or attach a file before sending.",
        ));
    }
    Ok(())
}

/// Checks that every outgoing attachment path still exists as a readable file.
fn validate_attachment_paths(paths: &[PathBuf]) -> Result<(), String> {
    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment");
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(format!("\u{201c}{name}\u{201d} is not a regular file.")),
            Err(err) => return Err(format!("Cannot read attachment \u{201c}{name}\u{201d}: {err}")),
        }
    }
    Ok(())
}

/// What became of paths offered as attachments (dropped or picked).
#[derive(Debug, Default)]
struct AddedAttachments {
    added: usize,
    duplicates: usize,
    folders: usize,
    /// Paths that could not be read: missing (often a file outside a sandbox
    /// the app cannot see), unreadable, or not a regular file.
    unreadable: usize,
    /// The first added file's name.
    first_added: Option<String>,
    /// The first unreadable path's name, and why it could not be read.
    first_unreadable: Option<(String, std::io::ErrorKind)>,
}

/// Appends unique regular files from `paths` into `target`.
fn add_attachment_paths(
    target: &mut Vec<PathBuf>,
    paths: impl IntoIterator<Item = PathBuf>,
) -> AddedAttachments {
    let mut out = AddedAttachments::default();
    let name_of = |path: &Path| {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
    };
    for path in paths {
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(meta) if meta.is_dir() => {
                out.folders += 1;
                continue;
            }
            result => {
                out.unreadable += 1;
                if out.first_unreadable.is_none() {
                    let kind = result.err().map_or(std::io::ErrorKind::InvalidInput, |e| e.kind());
                    out.first_unreadable = Some((name_of(&path), kind));
                }
                continue;
            }
        }
        if target.contains(&path) {
            out.duplicates += 1;
            continue;
        }
        if out.first_added.is_none() {
            out.first_added = Some(name_of(&path));
        }
        target.push(path);
        out.added += 1;
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A status line for `result`, and whether it is an error. `sandboxed` says
/// the app runs in a Flatpak, where files outside the sandbox are invisible.
fn summarize_added_attachments(
    result: AddedAttachments,
    sandboxed: bool,
) -> Option<(String, bool)> {
    let AddedAttachments {
        added,
        duplicates,
        folders,
        unreadable,
        first_added,
        first_unreadable,
    } = result;
    if added > 0 {
        let base = if added == 1 {
            format!("Attached {}", first_added.as_deref().unwrap_or("1 file"))
        } else {
            format!("Attached {added} files")
        };
        let mut skipped = Vec::new();
        if folders > 0 {
            skipped.push(plural(folders, "folder", "folders"));
        }
        if unreadable > 0 {
            skipped.push(plural(unreadable, "unreadable file", "unreadable files"));
        }
        if skipped.is_empty() {
            return Some((base, false));
        }
        return Some((format!("{base} (skipped {})", skipped.join(" and ")), false));
    }
    if let Some((name, kind)) = first_unreadable {
        let what = if unreadable == 1 {
            format!("\u{201c}{name}\u{201d}")
        } else {
            plural(unreadable, "file", "files")
        };
        let message = match kind {
            std::io::ErrorKind::NotFound if sandboxed => format!(
                "Could not attach {what}: Filament Mail cannot see it from its sandbox. \
                 Use Attach to choose it instead."
            ),
            std::io::ErrorKind::NotFound => format!("Could not attach {what}: it no longer exists."),
            std::io::ErrorKind::PermissionDenied => {
                format!("Could not attach {what}: permission denied.")
            }
            _ => format!("Could not attach {what}: only regular files can be attached."),
        };
        return Some((message, true));
    }
    if folders > 0 {
        return Some((
            "Folders cannot be attached. Attach the files inside them instead.".to_string(),
            true,
        ));
    }
    if duplicates > 0 {
        return Some((
            if duplicates == 1 {
                "File is already attached".to_string()
            } else {
                "Those files are already attached".to_string()
            },
            false,
        ));
    }
    None
}

/// Whether the app runs in a Flatpak sandbox.
fn sandboxed() -> bool {
    Path::new("/.flatpak-info").exists()
}

fn total_attachment_bytes(paths: &[PathBuf]) -> u64 {
    paths
        .iter()
        .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .sum()
}

/// How long ago mail was last synced, for the Sync button's tooltip:
/// "Last synced 3 minutes ago".
fn last_synced_label(synced: Option<std::time::SystemTime>) -> String {
    let Some(at) = synced else {
        return "Not synced yet".to_string();
    };
    let secs = at.elapsed().map_or(0, |d| d.as_secs());
    let plural = |n: u64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    let age = match secs {
        0..=44 => return "Last synced just now".to_string(),
        45..=3599 => plural((secs + 30) / 60, "minute"),
        3600..=86_399 => plural(secs / 3600, "hour"),
        _ => plural(secs / 86_400, "day"),
    };
    format!("Last synced {age} ago")
}

/// `path` with the home directory shown as `~`, for status messages.
fn home_relative(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// Pane widths and top-bar mode for one window size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PaneLayout {
    /// How many panes there is room for.
    class: LayoutClass,
    /// 0 while the folder rail is not beside the list (collapsed, or in a drawer).
    rail_w: f32,
    list_w: f32,
    /// Top-bar Sync and Settings show icons only.
    compact_top_bar: bool,
    /// Single-pane mobile navigation layout (`LayoutClass::Phone`).
    mobile: bool,
}

impl PaneLayout {
    #[cfg_attr(not(test), allow(dead_code))]
    fn for_width(width: f32) -> Self {
        Self::for_width_scaled(width, 1.0)
    }

    /// The layout for a window this wide that is not unusually short.
    #[cfg_attr(not(test), allow(dead_code))]
    fn for_width_scaled(width: f32, scale: f32) -> Self {
        Self::for_size(width, f32::INFINITY, scale)
    }

    fn for_size(width: f32, height: f32, scale: f32) -> Self {
        let factor = scale.clamp(0.9, 1.25);
        let class = LayoutClass::for_size(width, height, scale);
        let (rail_w, list_w) = match class {
            LayoutClass::Phone => (0.0, width),
            LayoutClass::Medium => (0.0, panes::medium_list_width(width, factor)),
            LayoutClass::Wide => {
                let rail_w = 240.0 * factor;
                let list_w = ((width - rail_w) * 0.36)
                    .clamp(280.0 * factor, 370.0 * factor)
                    .min((width - rail_w - 360.0).max(240.0));
                (rail_w, list_w)
            }
        };
        Self {
            class,
            rail_w,
            list_w,
            compact_top_bar: width < 1040.0,
            mobile: class == LayoutClass::Phone,
        }
    }
}
/// Resized windows are saved this long after the last change.
const WINDOW_STATE_SAVE_DELAY: Duration = Duration::from_millis(800);

/// Where the window opens: the saved size (centered, and no larger than the
/// screen) and maximized state, or the default size on first launch.
pub fn initial_window_bounds(cx: &gpui::App) -> WindowBounds {
    let saved = WindowState::load();
    let (mut w, mut h) = saved.map_or(DEFAULT_WINDOW_SIZE, |s| (s.width, s.height));
    w = w.max(MIN_WINDOW_SIZE.0);
    h = h.max(MIN_WINDOW_SIZE.1);
    if let Some(display) = cx.primary_display() {
        let screen = display.bounds().size;
        w = w.min(f32::from(screen.width));
        h = h.min(f32::from(screen.height));
    }
    let bounds = Bounds::centered(None, gpui::size(px(w), px(h)), cx);
    if saved.is_some_and(|s| s.maximized) {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

/// Horizontal inset of the reading pane. The pinned message header uses the same
/// inset so its text lines up with the scrolling body.
const READER_PAD_X: f32 = 24.0;

pub struct MailApp {
    focus_handle: FocusHandle,
    config: AppConfig,
    /// The cache, once `cache_open` has opened it (never in the sample inbox).
    db: Option<MailDb>,
    cache: cache_open::CacheOpen,
    demo_mode: bool,
    /// A print or PDF export is being prepared (one at a time).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    printing: bool,
    show_onboarding: bool,
    store: MailStore,
    /// Threads matching the search: the local index plus the server's matches.
    fts_hits: Option<HashSet<String>>,
    /// The server half of the search for the current query.
    server_search: Option<ServerSearch>,
    /// A server search job is running (one at a time).
    search_running: bool,
    /// Another search was asked for while one ran; start it when that ends.
    search_pending: bool,
    /// The query a debounce timer is waiting to send.
    search_waiting: Option<SearchKey>,
    /// Bumped by every query edit; a debounce timer only fires for its own.
    search_generation: u64,
    theme_pref: ThemePreference,
    system_appearance: WindowAppearance,
    theme_mode: ThemeMode,
    zoom_percent: u16,
    folder_selection: FolderSelection,
    active_account: Option<String>,
    filter_mode: FilterMode,
    search_query: TextBuffer,
    /// Search scope, parsed query, suggestions and recent searches.
    search_ui: search::SearchUi,
    selected_thread_id: Option<String>,
    active_input: ActiveInput,
    /// Field whose selection is being dragged with the left button.
    text_drag: Option<ActiveInput>,
    quick_reply_draft: TextBuffer,
    quick_reply_attachments: Vec<PathBuf>,
    /// Recipients, subject and quote kept after this reply was opened in the
    /// full composer. `None` is an ordinary reply.
    quick_reply_full: Option<ReplyCompose>,
    /// Per-thread quick-reply text and attachments saved when switching threads,
    /// so drafts aren't lost and files attached to one conversation never leak
    /// into another.
    quick_reply_stashes: HashMap<String, StashedReply>,
    palette_open: bool,
    palette_query: TextBuffer,
    palette_index: usize,
    compose_open: bool,
    compose_account_id: String,
    compose_to: TextBuffer,
    compose_cc: TextBuffer,
    compose_bcc: TextBuffer,
    compose_show_cc: bool,
    compose_show_bcc: bool,
    compose_subject: TextBuffer,
    /// The message, in the live Markdown editor Filament Edit uses.
    compose_body: MarkdownEditor,
    compose_rich_html: bool,
    compose_attachments: Vec<PathBuf>,
    compose_in_reply_to: Option<String>,
    compose_references: Vec<String>,
    /// Fingerprint of the composer as it opened. Closing asks before discarding
    /// only when the fields differ from it.
    compose_baseline: Option<u64>,
    /// The cached draft this composer is saved as: (account, row id).
    compose_draft: Option<(String, String)>,
    /// Fingerprint of the composer when it was last saved as a draft.
    compose_saved: Option<u64>,
    compose_kind: ComposeKind,
    /// Conversation whose reply is open in the full composer, so it can return
    /// to the reply box.
    compose_reply_thread: Option<String>,
    /// Signature and quoted message appended under the typed text. `None` when
    /// the composer body is already the whole message.
    compose_reply_suffix: Option<String>,
    /// `compose_rich_html` as the reply was expanded, so leaving the format
    /// toggle alone does not change how the reply box sends.
    compose_reply_opened_rich: bool,
    /// Which of the account's addresses the composer sends from.
    compose_sender: identities::ComposeSender,
    /// Bumped by every edit; the autosave timer only runs for the latest.
    autosave_generation: u64,
    reply_autosave_generation: u64,
    /// Sent messages waiting out the undo window.
    pending_sends: Vec<PendingSend>,
    next_send_id: u64,
    /// SMTP sends under way.
    sends_in_flight: usize,
    /// Quit asked while mail was being sent; quit when it is out.
    quit_when_idle: bool,
    /// "Quit without saving?" is open.
    quit_prompt: bool,
    /// People from cached mail, for completing recipients; rebuilt after the cache changes.
    contacts_cache: RefCell<Option<Arc<Vec<mail_core::contacts::Contact>>>>,
    /// The recipient fields' chips and the addresses not to suggest.
    recipients: recipients::RecipientUi,
    /// Find in message: the bar, its text, the matches in the open conversation, and the
    /// message headers' child positions in the reader (to scroll to).
    find_open: bool,
    find_query: TextBuffer,
    find_matches: Vec<find::FindMatch>,
    find_current: usize,
    find_html: find::HtmlFind,
    reader_header_children: Vec<(String, usize)>,
    /// The highlighted recipient suggestion, and whether Esc put the list away.
    suggest_index: usize,
    suggest_hidden: bool,
    /// Conversations chosen with Ctrl or Shift click (two or more act together), or
    /// in selection mode (any number).
    multi_selected: Vec<String>,
    multi_anchor: Option<String>,
    /// Selection mode (rows show checkboxes, a tap toggles one), and where it began.
    selection_mode: Option<selection::SelectionMode>,
    /// The conversation row being swiped.
    swipe: swipe::RowSwipe,
    /// "Move to" dialog, for these conversations.
    move_dialog: Option<Vec<String>>,
    move_scroll: ScrollHandle,
    move_filter: TextBuffer,
    move_index: usize,
    /// Conversations moving to a folder on the server, hidden until it finishes.
    moving_threads: HashSet<String>,
    /// Accounts that need the person: the banner's state (`app/account_problems.rs`).
    problems: account_problems::ProblemUi,
    /// The composer's footer asks "Discard this message?".
    compose_discard_prompt: bool,
    /// Send asked whether to go ahead (`app/send_checks.rs`).
    send_check: Option<SendCheck>,
    /// A conversation in Trash waiting for "Delete permanently?" to be confirmed,
    /// and the folder it is deleted from.
    pending_permanent_delete: Option<(String, FolderSelection)>,
    /// Several conversations, or a whole Trash or Junk, waiting for "Permanently
    /// delete?" to be confirmed (`app/empty_folder.rs`).
    pending_purge: Option<PurgeRequest>,
    /// Why the last send attempt stopped, shown in the composer.
    compose_error: Option<ComposeError>,
    add_account_open: bool,
    add_preset: ProviderKind,
    /// The account the form edits (its servers, password, name) rather than adds.
    add_editing: Option<String>,
    add_email: TextBuffer,
    add_password: TextBuffer,
    add_client_id: TextBuffer,
    /// Authorize URL shown while a Gmail or Outlook browser sign-in is in progress.
    add_oauth_url: Option<String>,
    add_imap_host: TextBuffer,
    add_smtp_host: TextBuffer,
    add_imap_port: u16,
    add_smtp_port: u16,
    /// Set when the address in the form was already looked up, so leaving the
    /// email field again doesn't replace servers the user then edited.
    add_looked_up_email: Option<String>,
    add_lookup_note: Option<String>,
    add_lookup_running: bool,
    /// Bumped whenever a lookup starts or the preset changes, so a late
    /// result can't fill the form for a different address.
    add_lookup_gen: u64,
    add_display_name: TextBuffer,
    add_connecting: bool,
    add_error: Option<String>,
    settings_open: bool,
    settings_tab: SettingsTab,
    about_open: bool,
    allow_remote_images_once: bool,
    /// Confirmations and progress, stacked near the bottom of the window. Add one
    /// with `set_status` or `set_status_undo`.
    toasts: Vec<Toast>,
    next_toast_id: u64,
    /// Failures, at most one per scope, shown as banners (`set_error`).
    errors: Vec<PaneError>,
    /// When the last sync finished, for the Sync button's tooltip.
    last_synced: Option<std::time::SystemTime>,
    /// Saved widths of the rail and list, and whether the rail is collapsed.
    pane_state: PaneState,
    /// A divider between panes is being dragged.
    pane_drag: Option<PaneDrag>,
    pane_save_pending: bool,
    /// Create / rename / delete folder dialog.
    folder_dialog: Option<FolderDialog>,
    folder_name: TextBuffer,
    /// A folder operation is running on the server.
    folder_busy: bool,
    /// Folders (account, mailbox) whose sub-folders are hidden in the rail.
    collapsed_folders: HashSet<(String, String)>,
    /// The rail's Folders section is collapsed.
    folders_collapsed: bool,
    /// "View source" for one message.
    source_view: Option<SourceView>,
    source_scroll: ScrollHandle,
    /// The confirm dialog for unsubscribing from a mailing list.
    unsubscribe_dialog: Option<unsubscribe::UnsubscribeDialog>,
    /// Senders (account, lowercase address) already unsubscribed from.
    unsubscribed: HashSet<(String, String)>,
    /// Messages whose header shows every recipient and the full date.
    expanded_headers: HashSet<String>,
    /// The last frame used the single-pane phone layout.
    mobile_layout: bool,
    /// How many panes the last frame had room for.
    layout_class: LayoutClass,
    /// Width of the reading pane in the last frame (counting any resize border),
    /// which decides how its rows wrap.
    reader_width: f32,
    /// Decoded thumbnails of image attachments, and the thread decoding them.
    pictures: RefCell<image_attachments::Pictures>,
    /// Meeting invitations read from calendar parts, and the answers given.
    invites: RefCell<invite::Invites>,
    /// The full-window picture viewer, while open.
    image_viewer: Option<image_viewer::ImageViewer>,
    is_syncing: bool,
    spinner_frame: usize,
    thread_list_scroll: UniformListScrollHandle,
    rail_scroll: ScrollHandle,
    reader_scroll: ScrollHandle,
    /// The thread `reader_scroll` belongs to; another thread starts at the top.
    reader_scroll_thread: Option<String>,
    /// The message the last next/previous-message key went to (`app/keyboard.rs`).
    reader_cursor: Option<String>,
    reply_scroll: ScrollHandle,
    compose_fields_scroll: ScrollHandle,
    /// Ticks while the mouse drags in the composer's body, to scroll it when
    /// the pointer is past its top or bottom.
    compose_drag_ticker: Option<gpui::Task<()>>,
    /// The spelling dictionary, loaded in the background when the composer
    /// first opens. `None` while loading or when no dictionary is installed.
    spell: Option<SpellChecker>,
    spell_requested: bool,
    /// The misspelled word a context menu was opened on, with its
    /// suggestions.
    spell_menu: Option<(std::ops::Range<usize>, Vec<String>)>,
    palette_scroll: ScrollHandle,
    settings_scroll: ScrollHandle,
    about_scroll: ScrollHandle,
    add_account_scroll: ScrollHandle,
    onboard_scroll: ScrollHandle,
    /// Painted by `AppShell` beneath this view, wherever `field_slot` places it.
    empty_field: Entity<BrailleField>,
    field_slot: FieldSlot,
    html_views: HtmlViewCache,
    /// Messages the user asked to see without dark adaptation.
    html_original_colors: HashSet<String>,
    /// The link the pointer is over in a rendered message, shown at the window's corner.
    hovered_link: Option<String>,
    /// Read messages currently collapsed in long threads (3+ messages).
    collapsed_messages: HashSet<String>,
    /// Messages of the open conversation that show their quoted history.
    quotes: quotes::QuoteToggles,
    plain_views: HashMap<String, Vec<Entity<SelectableText>>>,
    /// A drag selection under way across a plain-text message's blocks.
    plain_drag: Option<plain_select::PlainDrag>,
    context_menu: Option<ContextMenuState>,
    app_menu_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// One persistent IMAP worker per account, created on first use.
    imap_workers: RefCell<HashMap<String, ImapWorker>>,
    /// Sink the workers report failures/cache changes into (drained by a
    /// task started in `new`).
    worker_events: EventSink,
    spinner_running: bool,
    /// A sync job is running, visible (`is_syncing`) or quiet.
    sync_running: bool,
    pending_syncs: PendingSyncs,
    /// One INBOX watcher per connected account (IDLE, or polling).
    inbox_watchers: HashMap<String, InboxWatcher>,
    /// The network, and the changes still waiting for the servers.
    connectivity: offline::Connectivity,
    /// Scrollback fetch in progress.
    older_loading: bool,
    /// (account, mailbox) pairs with nothing older left on the server.
    older_exhausted: HashSet<(String, String)>,
    /// The last scrollback failure and the folder it was for; stops the list end
    /// from retrying on every frame until the user asks again.
    older_error: Option<(FolderSelection, String)>,
    /// Account whose display name is being edited in Settings → Accounts.
    settings_name_edit: Option<String>,
    settings_name_buffer: TextBuffer,
    /// Account whose signature is being edited in Settings → Writing.
    signature_edit: Option<String>,
    signature_buffer: TextBuffer,
    /// The alias being added or edited in Settings → Accounts.
    identity_editor: identities::IdentityEditor,
    /// Keys in effect, from defaults plus `config.shortcuts`.
    keymap: Keymap,
    /// Settings → Shortcuts is waiting for a key to add to this command.
    shortcut_recording: Option<Command>,
    /// Latest window size/maximized state, and the one last written to disk.
    window_state: Option<WindowState>,
    window_state_saved: Option<WindowState>,
    window_state_save_pending: bool,
    /// Bumped whenever `MailApp` itself notifies, so repaints it did not ask for (a
    /// hover style or focus change refreshing the window) reuse the filtered thread
    /// index list without rescanning.
    render_rev: u64,
    cached_visible: Option<(u64, Arc<Vec<usize>>)>,
    /// Mobile navigation drawer visibility.
    mobile_drawer_open: bool,
    /// Animated drawer progress (0.0 closed .. 1.0 open).
    mobile_drawer_anim: UiTransition,
    /// Mobile top-bar inline search visibility.
    mobile_search_open: bool,
    /// Current pull-to-refresh drag height on the mobile thread list (dp).
    pull_refresh_px: f32,
    /// Whether the current pull-to-refresh gesture has crossed the trigger threshold.
    pull_refresh_armed: bool,
    /// Animated pull-to-refresh indicator height (tracks finger drag, eases back on release).
    pull_refresh_anim: UiTransition,
    /// Subtle slide-in progress (0.0 .. 1.0) when opening a thread on mobile.
    mobile_reader_anim: UiTransition,
    /// True while the shared mobile UI animation loop is running.
    ui_anim_running: bool,
    /// Last soft-keyboard visibility sent to Android IME.
    last_soft_keyboard: bool,
    /// Last status/nav bar dark-mode state sent to Android.
    last_system_bars_dark: Option<bool>,
    /// Messages already seen, to notify only about mail that arrives.
    new_mail: NewMailTracker,
    /// Whether the main window is open and focused (no new-mail notifications then).
    window_focused: bool,
    times: times::Times,
    title: title::WindowTitle,
    outbox: outbox::Outbox,
    later: later::LaterState,
}

/// Everything needed to put a composed message back if sending fails.
#[derive(Debug, Clone)]
struct ComposeSnapshot {
    account_id: String,
    to: String,
    cc: String,
    bcc: String,
    show_cc: bool,
    show_bcc: bool,
    subject: String,
    body: String,
    rich_html: bool,
    attachments: Vec<PathBuf>,
    in_reply_to: Option<String>,
    references: Vec<String>,
    /// The saved draft the message was written in, removed once the mail is out.
    draft: Option<(String, String)>,
    kind: ComposeKind,
    /// Set when this message was expanded from a reply box.
    reply_thread: Option<String>,
    reply_suffix: Option<String>,
    reply_opened_rich: bool,
    /// The alias it is from (`ComposeSender::email`).
    from: String,
}

/// A reply the reply box is ready to send.
struct OutgoingReply {
    account_id: String,
    /// The alias it goes out as; empty for the account's own address.
    from: String,
    to: String,
    cc: String,
    bcc: String,
    subject: String,
    body: String,
    rich_html: bool,
    in_reply_to: Option<String>,
    references: Vec<String>,
    thread_key: Option<String>,
}

/// The reply box after the full composer is closed back into it.
struct ReturnedReply {
    body: String,
    attachments: Vec<PathBuf>,
    full: Option<ReplyCompose>,
}

/// Where a send started, so it can be finished (or undone) once SMTP returns.
#[derive(Debug, Clone)]
enum SendOrigin {
    Compose(ComposeSnapshot),
    QuickReply {
        thread_id: String,
        thread_key: Option<String>,
        /// Text shown in the reply box (not the quote appended on send).
        body: String,
        attachments: Vec<PathBuf>,
        full: Option<ReplyCompose>,
    },
}

fn build_accounts_from_config(cfg: &AppConfig) -> Vec<Account> {
    cfg.accounts
        .iter()
        .map(|acc| {
            let status = match &acc.auth {
                AuthConfig::Password { .. } => match secrets::load_password(&acc.id) {
                    Ok(Some(_)) => AccountStatus::Connected,
                    Ok(None) => AccountStatus::NeedsAuth("Password missing in keyring".to_string()),
                    Err(e) => AccountStatus::Error(format!("Keyring error: {e}")),
                },
                AuthConfig::OAuth2Pkce { .. } => match oauth::has_refresh_token(&acc.id) {
                    Ok(true) => AccountStatus::Connected,
                    Ok(false) => {
                        AccountStatus::NeedsAuth("OAuth2 sign-in required".to_string())
                    }
                    Err(e) => AccountStatus::Error(format!("Keyring error: {e}")),
                },
            };
            Account {
                id: acc.id.clone(),
                label: acc.label.clone(),
                email: acc.email.clone(),
                provider: acc.provider,
                status,
                identities: acc.identities.clone(),
            }
        })
        .collect()
}

/// One message in the reading-pane scroller. `header_child` and `end_child` are
/// indexes of that message's direct children, so a pinned header can be pushed
/// up by the next message's top edge.
struct ReaderSpan {
    msg_index: usize,
    header_child: usize,
    end_child: usize,
    expanded: bool,
}

fn pinned_reader_header(handle: &ScrollHandle, spans: &[ReaderSpan]) -> Option<(usize, Pixels)> {
    let viewport = handle.bounds();
    if viewport.size.height <= px(0.0) {
        return None;
    }
    let offset_y = clamped_scroll_offset(handle).y;
    let mut chosen = None;
    for span in spans {
        if !span.expanded {
            continue;
        }
        let Some(header) = handle.bounds_for_item(span.header_child) else {
            continue;
        };
        let Some(end) = handle.bounds_for_item(span.end_child) else {
            continue;
        };
        if let Some(translate) = sticky_header_translate(
            header.top(),
            header.size.height,
            end.bottom(),
            offset_y,
            viewport.top(),
        ) {
            chosen = Some((span.msg_index, translate));
        }
    }
    chosen
}

/// `host` or `host:port`. An unparsable suffix keeps the whole string and
/// the port already chosen for this field.
fn split_host_port(text: &str, default_port: u16) -> Option<(String, u16)> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some((host, port)) = text.rsplit_once(':')
        && !host.is_empty()
        && !host.contains(':')
        && let Ok(port) = port.parse::<u16>()
        && port > 0
    {
        return Some((host.to_string(), port));
    }
    Some((text.to_string(), default_port))
}

fn host_field_label(kind: &str, text: &str, default_port: u16, imap: bool) -> String {
    let port = split_host_port(text, default_port)
        .map(|(_, port)| port)
        .unwrap_or(default_port);
    let mode = if imap {
        if port == 993 { "TLS" } else { "STARTTLS" }
    } else if port == 465 {
        "TLS"
    } else {
        "STARTTLS"
    };
    format!("{kind} host ({port} {mode})")
}

impl MailApp {
    /// The app's state, with no window yet: [`Self::attach_window`] connects one, and
    /// the app outlives it when it closes to the tray.
    pub fn new(cx: &mut Context<Self>, demo_mode: bool) -> Self {
        let focus_handle = cx.focus_handle();

        // A config that fails to load is replaced by read-only defaults:
        // the app still starts, but nothing overwrites the user's file.
        let (config, config_error) =
            AppConfig::load_or_read_only_default(&AppConfig::config_path());
        // First run asks for an account. The sample inbox is only `--demo`.
        let show_onboarding = config.accounts.is_empty() && !demo_mode;

        let (store, launch_toast) = if demo_mode {
            (
                mock::seed_store(),
                Some("Sample inbox · open Settings anytime to connect an account".to_string()),
            )
        } else if show_onboarding {
            (
                MailStore::new(Vec::new(), Vec::new()),
                Some("Welcome · connect an account".to_string()),
            )
        } else {
            // The conversations and folders come with the cache (`cache_open`).
            let accounts = build_accounts_from_config(&config);
            (MailStore::new(accounts, Vec::new()), None)
        };
        let (keymap, keymap_problems) = Keymap::from_config(&config);
        let launch_error = match &config_error {
            Some(err) => Some(format!(
                "Settings could not be loaded ({err}). Running with defaults; changes will NOT be saved until the file is fixed."
            )),
            None if !keymap_problems.is_empty() => Some(format!(
                "Some shortcuts in config.toml were ignored: {}",
                keymap_problems.join("; ")
            )),
            None => None,
        };
        let launch_toast = launch_toast.filter(|_| launch_error.is_none());

        let (worker_tx, mut worker_rx) = futures::channel::mpsc::unbounded::<WorkerEvent>();
        let worker_events: EventSink = Arc::new(move |event| {
            let _ = worker_tx.unbounded_send(event);
        });
        cx.spawn(async move |this, cx| {
            while let Some(event) = worker_rx.next().await {
                if this
                    .update(cx, |app, cx| app.handle_worker_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let initial_account = store
            .accounts
            .first()
            .map(|a| a.id.clone())
            .unwrap_or_else(|| "mail".to_string());

        let theme_pref = ThemePreference::from_config_str(&config.theme);
        let system_appearance = cx.window_appearance();
        let theme_mode = theme_pref.resolve(system_appearance);
        let zoom_percent = clamp_zoom_percent(config.zoom);
        let braille_mode = BrailleMode::from_config_str(&config.braille_mode);
        motion::apply_motion_setting(&config.motion, cx);
        // No conversation is open at launch, so the empty-state field runs.
        let initial_field_active = true;

        let empty_field = cx.new(|cx| {
            let mut bf =
                BrailleField::new(theme_mode, BraillePattern::Drift, BrailleMask::Center, cx);
            bf.set_mode(braille_mode);
            bf.cycle_patterns(FIELD_CYCLE_AFTER);
            bf.set_active(initial_field_active);
            bf
        });
        let field_slot = empty_field.read(cx).slot();

        let mut app = Self {
            focus_handle,
            config,
            db: None,
            cache: if demo_mode {
                Default::default()
            } else {
                cache_open::CacheOpen::opening(Instant::now())
            },
            demo_mode,
            printing: false,
            show_onboarding,
            store,
            fts_hits: None,
            server_search: None,
            search_running: false,
            search_pending: false,
            search_waiting: None,
            search_generation: 0,
            theme_pref,
            system_appearance,
            theme_mode,
            zoom_percent,
            folder_selection: FolderSelection::Role(FolderRole::Inbox),
            active_account: None,
            filter_mode: FilterMode::All,
            search_query: TextBuffer::new(),
            search_ui: Default::default(),
            selected_thread_id: None,
            active_input: if show_onboarding && !cfg!(target_os = "android") {
                ActiveInput::AddEmail
            } else {
                ActiveInput::None
            },
            text_drag: None,
            quick_reply_draft: TextBuffer::new(),
            quick_reply_attachments: Vec::new(),
            quick_reply_full: None,
            quick_reply_stashes: HashMap::new(),
            palette_open: false,
            palette_query: TextBuffer::new(),
            palette_index: 0,
            compose_open: false,
            compose_account_id: initial_account,
            compose_to: TextBuffer::new(),
            compose_cc: TextBuffer::new(),
            compose_bcc: TextBuffer::new(),
            compose_show_cc: false,
            compose_show_bcc: false,
            compose_subject: TextBuffer::new(),
            compose_body: composer::new_body_editor(""),
            compose_rich_html: true,
            compose_attachments: Vec::new(),
            compose_in_reply_to: None,
            compose_references: Vec::new(),
            compose_baseline: None,
            compose_draft: None,
            compose_saved: None,
            compose_kind: ComposeKind::New,
            compose_reply_thread: None,
            compose_reply_suffix: None,
            compose_reply_opened_rich: false,
            compose_sender: identities::ComposeSender::default(),
            autosave_generation: 0,
            reply_autosave_generation: 0,
            pending_sends: Vec::new(),
            next_send_id: 0,
            sends_in_flight: 0,
            quit_when_idle: false,
            quit_prompt: false,
            contacts_cache: RefCell::new(None),
            recipients: Default::default(),
            find_open: false,
            find_query: TextBuffer::new(),
            find_matches: Vec::new(),
            find_current: 0,
            find_html: Default::default(),
            reader_header_children: Vec::new(),
            suggest_index: 0,
            suggest_hidden: false,
            multi_selected: Vec::new(),
            multi_anchor: None,
            selection_mode: None,
            swipe: swipe::RowSwipe::default(),
            move_dialog: None,
            move_scroll: ScrollHandle::new(),
            move_filter: TextBuffer::new(),
            move_index: 0,
            moving_threads: HashSet::new(),
            problems: Default::default(),
            compose_discard_prompt: false,
            compose_error: None,
            pending_permanent_delete: None,
            pending_purge: None,
            send_check: None,
            add_account_open: false,
            add_preset: ProviderKind::Imap,
            add_editing: None,
            add_email: TextBuffer::new(),
            add_password: TextBuffer::new(),
            add_client_id: TextBuffer::new(),
            add_oauth_url: None,
            add_imap_host: TextBuffer::new(),
            add_smtp_host: TextBuffer::new(),
            add_imap_port: 993,
            add_smtp_port: 465,
            add_looked_up_email: None,
            add_lookup_note: None,
            add_lookup_running: false,
            add_lookup_gen: 0,
            add_display_name: TextBuffer::new(),
            add_connecting: false,
            add_error: None,
            settings_open: false,
            settings_tab: SettingsTab::Accounts,
            about_open: false,
            allow_remote_images_once: false,
            toasts: launch_toast
                .map(|text| Toast::new(0, text, None))
                .into_iter()
                .collect(),
            next_toast_id: 1,
            errors: launch_error
                .map(|text| PaneError {
                    scope: ErrorScope::App,
                    text,
                    expanded: false,
                })
                .into_iter()
                .collect(),
            last_synced: None,
            pane_state: PaneState::load(),
            pane_drag: None,
            pane_save_pending: false,
            folder_dialog: None,
            folder_name: TextBuffer::new(),
            folder_busy: false,
            collapsed_folders: HashSet::new(),
            folders_collapsed: false,
            source_view: None,
            source_scroll: ScrollHandle::new(),
            unsubscribe_dialog: None,
            unsubscribed: HashSet::new(),
            expanded_headers: HashSet::new(),
            mobile_layout: false,
            layout_class: LayoutClass::Wide,
            reader_width: 0.0,
            pictures: RefCell::default(),
            invites: RefCell::default(),
            image_viewer: None,
            is_syncing: false,
            spinner_frame: 0,
            thread_list_scroll: UniformListScrollHandle::new(),
            rail_scroll: ScrollHandle::new(),
            reader_scroll: ScrollHandle::new(),
            reader_scroll_thread: None,
            reader_cursor: None,
            reply_scroll: ScrollHandle::new(),
            compose_fields_scroll: ScrollHandle::new(),
            compose_drag_ticker: None,
            spell: None,
            spell_requested: false,
            spell_menu: None,
            palette_scroll: ScrollHandle::new(),
            settings_scroll: ScrollHandle::new(),
            about_scroll: ScrollHandle::new(),
            add_account_scroll: ScrollHandle::new(),
            onboard_scroll: ScrollHandle::new(),
            empty_field,
            field_slot,
            html_views: HtmlViewCache::new(HTML_VIEW_CACHE),
            html_original_colors: HashSet::new(),
            hovered_link: None,
            collapsed_messages: HashSet::new(),
            quotes: Default::default(),
            plain_views: HashMap::new(),
            plain_drag: None,
            context_menu: None,
            app_menu_bounds: Rc::new(Cell::new(None)),
            imap_workers: RefCell::new(HashMap::new()),
            worker_events,
            spinner_running: false,
            sync_running: false,
            pending_syncs: PendingSyncs::default(),
            inbox_watchers: HashMap::new(),
            connectivity: offline::Connectivity::default(),
            older_loading: false,
            older_exhausted: HashSet::new(),
            older_error: None,
            settings_name_edit: None,
            settings_name_buffer: TextBuffer::new(),
            signature_edit: None,
            signature_buffer: TextBuffer::new(),
            identity_editor: identities::IdentityEditor::default(),
            keymap,
            shortcut_recording: None,
            window_state: None,
            window_state_saved: WindowState::load(),
            window_state_save_pending: false,
            render_rev: 0,
            cached_visible: None,
            mobile_drawer_open: false,
            mobile_drawer_anim: UiTransition::settled(0.0),
            mobile_search_open: false,
            pull_refresh_px: 0.0,
            pull_refresh_armed: false,
            pull_refresh_anim: UiTransition::settled(0.0),
            mobile_reader_anim: UiTransition::settled(1.0),
            ui_anim_running: false,
            last_soft_keyboard: false,
            last_system_bars_dark: None,
            new_mail: NewMailTracker::default(),
            window_focused: false,
            times: Default::default(),
            title: Default::default(),
            outbox: Default::default(),
            later: Default::default(),
        };
        // What needs the cache starts once it is open, off this thread; the
        // sample inbox has none to wait for.
        if app.demo_mode {
            app.start_with_cache(cx);
        } else {
            app.start_cache_open(cx);
        }
        cx.observe_self(|this, cx| {
            this.render_rev = this.render_rev.wrapping_add(1);
            // Every state change that shows or hides the empty state notifies, so the
            // field follows here, outside the draw. (`AppShell` renders the field before
            // this view in each frame, so setting it from `render` would lag a frame
            // and could leave its animation stopped.)
            this.sync_braille_state(cx);
            this.refresh_window_title();
            let unread = this.inbox_unread();
            crate::desktop::set_unread_count(cx, unread);
        })
        .detach();
        crate::html_view::prewarm();

        if !app.demo_mode {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(FULL_SYNC_EVERY).await;
                    let alive = this.update(cx, |app, cx| {
                        if !app.config.accounts.is_empty() {
                            app.request_sync(SyncScope::All, false, cx);
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        app
    }

    /// Connects a newly opened main window: focus, theme changes, and saving its size.
    pub(crate) fn attach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        filament_ui::fl_focus_home(&self.focus_handle, window, cx);
        self.sync_system_appearance(window.appearance(), cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            this.sync_system_appearance(window.appearance(), cx);
            window.refresh();
        })
        .detach();
        self.window_activity_changed(window.is_window_active(), cx);
        cx.observe_window_activation(window, |this, window, cx| {
            this.window_activity_changed(window.is_window_active(), cx);
        })
        .detach();
        self.track_window_state(window, cx);
        self.title.window_opened();
        self.refresh_window_title();
        self.start_time_upkeep(cx);
        cx.notify();
    }

    pub(crate) fn background_settings(&self) -> crate::desktop::BackgroundSettings {
        crate::desktop::BackgroundSettings {
            notify_new_mail: self.config.notify_new_mail,
            notification_text: crate::new_mail::NotificationText::from_config_str(
                &self.config.notification_text,
            ),
            badge_unread: self.config.badge_unread,
            close_to_tray: self.config.close_to_tray,
            start_in_tray: self.config.start_in_tray,
            start_at_login: self.config.start_at_login,
        }
    }

    /// Saves and applies a change to the background options. `autostart` also
    /// (re)applies starting at login, which may ask the user; a refusal turns the
    /// option back off.
    fn background_settings_changed(&mut self, autostart: bool, cx: &mut Context<Self>) {
        let _ = self.config.save();
        crate::desktop::apply_settings(cx, self.background_settings());
        if autostart {
            let enabled = self.config.start_at_login;
            let this = cx.entity().downgrade();
            crate::desktop::set_start_at_login(cx, enabled, move |result, cx| {
                let Err(err) = result else { return };
                let _ = this.update(cx, |app, cx| {
                    if enabled && app.config.start_at_login {
                        app.config.start_at_login = false;
                        let _ = app.config.save();
                    }
                    app.set_error(format!("Start at login: {err}"));
                    cx.notify();
                });
            });
        }
        cx.notify();
    }

    /// Unread conversations in the unified Inbox, for the tray icon.
    pub(crate) fn inbox_unread(&self) -> usize {
        self.store.unread_count(None, FolderRole::Inbox)
    }

    /// "Check for new mail" from the tray.
    pub(crate) fn sync_now(&mut self, cx: &mut Context<Self>) {
        if !self.demo_mode && !self.config.accounts.is_empty() {
            self.trigger_sync(cx);
        }
    }

    /// Opens a conversation from a new-mail notification, in the Inbox with nothing
    /// (account scope, filter, search) hiding it from the list.
    pub(crate) fn open_notified_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let Some(account_id) = self
            .store
            .threads
            .iter()
            .find(|t| t.id == thread_id)
            .map(|t| t.account_id.clone())
        else {
            return;
        };
        if self.active_account.as_deref().is_some_and(|a| a != account_id) {
            self.active_account = None;
        }
        self.filter_mode = FilterMode::All;
        if !self.search_query.as_str().is_empty() {
            self.clear_search(cx);
        }
        self.open_folder(FolderSelection::Role(FolderRole::Inbox), cx);
        if let Some(pos) = self
            .visible_thread_indices()
            .iter()
            .position(|&i| self.store.threads[i].id == thread_id)
        {
            self.thread_list_scroll.scroll_to_item(pos, ScrollStrategy::Center);
        }
        self.select_thread(thread_id, cx);
    }

    /// Saves the window's size and maximized state shortly after it changes, and
    /// right away when the window is closed.
    fn track_window_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_state = Some(self.window_state_of(window));
        cx.observe_window_bounds(window, |this, window, cx| {
            this.window_state = Some(this.window_state_of(window));
            if this.window_state_save_pending {
                return;
            }
            this.window_state_save_pending = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WINDOW_STATE_SAVE_DELAY).await;
                let _ = this.update(cx, |app, _| {
                    app.window_state_save_pending = false;
                    app.save_window_state();
                });
            })
            .detach();
        })
        .detach();
        let app = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            // Closing the last window ends the app unless it lives on in the tray;
            // unsaved work or mail still being sent keeps it open.
            let quitting = !crate::desktop::keeps_running(cx);
            app.update(cx, |app, cx| {
                if quitting && !app.request_quit(cx) {
                    return false;
                }
                app.save_window_state_now(window);
                app.window_activity_changed(false, cx);
                true
            })
            .unwrap_or(true)
        });
    }

    /// The window's state to restore next launch. A maximized window keeps the
    /// size it had before maximizing, so un-maximizing after a restart returns there.
    fn window_state_of(&self, window: &Window) -> WindowState {
        let (bounds, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
        };
        let (width, height) = match (maximized, self.window_state.or(self.window_state_saved)) {
            (true, Some(prev)) => (prev.width, prev.height),
            _ => (f32::from(bounds.size.width), f32::from(bounds.size.height)),
        };
        WindowState {
            width,
            height,
            maximized,
        }
    }

    pub(crate) fn save_window_state(&mut self) {
        let Some(state) = self.window_state else {
            return;
        };
        if self.window_state_saved == Some(state) {
            return;
        }
        if state.save().is_ok() {
            self.window_state_saved = Some(state);
        }
    }

    /// Records and saves the window state at once (the window is going away).
    fn save_window_state_now(&mut self, window: &Window) {
        self.window_state = Some(self.window_state_of(window));
        self.save_window_state();
    }

    pub(crate) fn theme_mode(&self) -> ThemeMode {
        self.theme_mode
    }

    /// The empty-state field, for `AppShell` to render beneath this view.
    pub(crate) fn braille_field(&self) -> Entity<BrailleField> {
        self.empty_field.clone()
    }

    fn sync_braille_state(&mut self, cx: &mut Context<Self>) {
        let active =
            (self.show_onboarding || self.selected_thread_id.is_none()) && !self.dialog_open();
        let mode = BrailleMode::from_config_str(&self.config.braille_mode);
        let theme = self.theme_mode;
        self.empty_field.update(cx, |field, cx| {
            let theme_changed = field.set_theme(theme);
            let mode_changed = field.set_mode(mode);
            let active_changed = field.set_active(active);
            if theme_changed || mode_changed || active_changed {
                cx.notify();
            }
        });
    }

    fn visible_thread_indices(&self) -> Vec<usize> {
        let mut shown = self.search_visible_indices().unwrap_or_else(|| {
            self.store.filtered_threads_for_selection(
                self.active_account.as_deref(),
                &self.folder_selection,
                self.filter_mode,
                "",
                None,
            )
        });
        if !self.moving_threads.is_empty() {
            shown.retain(|&i| !self.moving_threads.contains(&self.store.threads[i].id));
        }
        shown
    }

    fn cached_visible_thread_indices(&mut self) -> Arc<Vec<usize>> {
        if let Some((rev, cached)) = &self.cached_visible
            && *rev == self.render_rev
        {
            return cached.clone();
        }
        let fresh = Arc::new(self.visible_thread_indices());
        self.cached_visible = Some((self.render_rev, fresh.clone()));
        fresh
    }

    /// The query, account, folder and scope a server search would run for now.
    fn search_key(&self) -> Option<SearchKey> {
        let query = self.search_query.as_str().trim();
        if self.demo_mode || mail_core::search_query::SearchQuery::parse_now(query).is_empty() {
            return None;
        }
        Some(SearchKey {
            query: query.to_string(),
            account: self.active_account.clone(),
            selection: self.folder_selection.clone(),
            scope: self.search_ui.scope,
        })
    }

    /// Sends the query to the server once typing pauses. Results the server
    /// already gave for this exact query and folder are kept.
    fn schedule_server_search(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.search_key() else {
            self.server_search = None;
            self.search_waiting = None;
            return;
        };
        if self.server_search.as_ref().is_some_and(|s| s.key == key)
            || self.search_waiting.as_ref() == Some(&key)
        {
            return;
        }
        self.search_generation += 1;
        let generation = self.search_generation;
        self.search_waiting = Some(key);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |app, cx| {
                if app.search_generation != generation {
                    return;
                }
                app.search_waiting = None;
                app.start_server_search(false, cx);
            });
        })
        .detach();
    }

    /// The account or folder changed under a search: drop the old server
    /// matches and search the new scope.
    fn search_scope_changed(&mut self, cx: &mut Context<Self>) {
        if self.search_query.as_str().trim().is_empty() {
            return;
        }
        self.refresh_search_fts();
        self.schedule_server_search(cx);
    }

    /// Empties the search box and forgets the server matches.
    fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.fts_hits = None;
        self.server_search = None;
        self.search_waiting = None;
        self.search_generation += 1;
        self.search_edited(cx);
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    /// Runs the current query on the server: every mailbox behind the open
    /// folder is searched and its newest matches are downloaded. `force`
    /// repeats a search that already has results.
    fn start_server_search(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(key) = self.search_key() else {
            return;
        };
        if self.search_running {
            self.search_pending = true;
            return;
        }
        if !force
            && self
                .server_search
                .as_ref()
                .is_some_and(|s| s.key == key && s.error.is_none())
        {
            return;
        }
        let targets = self.search_targets();
        if targets.is_empty() {
            return;
        }
        self.search_waiting = None;
        self.server_search = Some(ServerSearch {
            key: key.clone(),
            mailboxes: Vec::new(),
            loading: true,
            error: None,
            more_failed: false,
        });
        self.search_running = true;
        self.ensure_spinner(cx);
        cx.notify();
        let query = key.query.clone();
        let job = run_blocking("server-search", move || {
            let mut db = MailDb::open_default().map_err(|e| format!("SQLite error: {e}"))?;
            let mut found = Vec::new();
            let mut fetched = 0usize;
            let mut first_err: Option<String> = None;
            for (cfg, targets) in targets {
                let result = oauth::load_session_secret(&cfg)
                    .map_err(|e| e.to_string())
                    .and_then(|secret| {
                        imap_smtp::search_mailboxes(
                            &cfg,
                            &secret,
                            &query,
                            &targets,
                            &mut db,
                            imap_smtp::SEARCH_PAGE,
                        )
                        .map_err(|e| format!("{e:#}"))
                    });
                match result {
                    Ok(results) => {
                        for (target, result) in targets.into_iter().zip(results) {
                            fetched += result.fetched;
                            let shown = result.uids.len().min(imap_smtp::SEARCH_PAGE);
                            found.push(SearchedMailbox {
                                account_id: cfg.id.clone(),
                                mailbox: target.mailbox,
                                role: target.role,
                                uids: result.uids,
                                shown,
                            });
                        }
                    }
                    Err(err) => {
                        first_err.get_or_insert(format!("{}: {err}", cfg.label));
                    }
                }
            }
            Ok::<_, String>((found, fetched, first_err))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.search_running = false;
                let (found, fetched, error) = match result {
                    Ok((found, fetched, first_err)) => (found, fetched, first_err),
                    Err(err) => (Vec::new(), 0, Some(err)),
                };
                if let Some(search) = app.server_search.as_mut().filter(|s| s.key == key) {
                    search.mailboxes = found;
                    search.loading = false;
                    search.error = error.clone();
                    if let Some(err) = error {
                        app.set_error(format!("Server search failed: {err}"));
                    }
                }
                app.finish_search_job(fetched, cx);
            });
        })
        .detach();
    }

    /// Downloads the next page of server matches for the current search.
    fn load_more_search_results(&mut self, cx: &mut Context<Self>) {
        if self.search_running {
            return;
        }
        let Some(key) = self.search_key() else {
            return;
        };
        let Some(search) = self.server_search.as_mut().filter(|s| s.key == key) else {
            return;
        };
        let page = imap_smtp::SEARCH_PAGE;
        let mut pages: Vec<(AccountConfig, Vec<(String, FolderRole, Vec<u32>)>)> = Vec::new();
        for mb in &search.mailboxes {
            let next = &mb.uids[mb.shown..mb.uids.len().min(mb.shown + page)];
            if next.is_empty() {
                continue;
            }
            let entry = (mb.mailbox.clone(), mb.role, next.to_vec());
            if let Some((_, list)) = pages.iter_mut().find(|(cfg, _)| cfg.id == mb.account_id) {
                list.push(entry);
            } else if let Some(cfg) = self.config.accounts.iter().find(|a| a.id == mb.account_id) {
                pages.push((cfg.clone(), vec![entry]));
            }
        }
        if pages.is_empty() {
            return;
        }
        search.loading = true;
        search.error = None;
        search.more_failed = false;
        self.search_running = true;
        self.ensure_spinner(cx);
        cx.notify();
        let job = run_blocking("search-more", move || {
            let mut db = MailDb::open_default().map_err(|e| format!("SQLite error: {e}"))?;
            let mut fetched = 0usize;
            let mut first_err: Option<String> = None;
            for (cfg, pages) in pages {
                let result = oauth::load_session_secret(&cfg)
                    .map_err(|e| e.to_string())
                    .and_then(|secret| {
                        imap_smtp::fetch_search_hits(&cfg, &secret, &pages, &mut db)
                            .map_err(|e| format!("{e:#}"))
                    });
                match result {
                    Ok(n) => fetched += n,
                    Err(err) => {
                        first_err.get_or_insert(format!("{}: {err}", cfg.label));
                    }
                }
            }
            Ok::<_, String>((fetched, first_err))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.search_running = false;
                let (fetched, error) = match result {
                    Ok((fetched, first_err)) => (fetched, first_err),
                    Err(err) => (0, Some(err)),
                };
                if let Some(search) = app.server_search.as_mut().filter(|s| s.key == key) {
                    search.loading = false;
                    match error {
                        Some(err) => {
                            let msg = format!("Could not load more matches: {err}");
                            search.error = Some(err);
                            search.more_failed = true;
                            app.set_error(msg);
                        }
                        None => {
                            for mb in &mut search.mailboxes {
                                mb.shown = mb.uids.len().min(mb.shown + page);
                            }
                        }
                    }
                }
                app.finish_search_job(fetched, cx);
            });
        })
        .detach();
    }

    /// After a search job: show what it downloaded and start a search that
    /// was asked for while it ran.
    fn finish_search_job(&mut self, fetched: usize, cx: &mut Context<Self>) {
        if fetched > 0 {
            self.reload_store_from_db(cx);
        }
        self.refresh_search_fts();
        self.ensure_valid_selection(cx);
        if std::mem::take(&mut self.search_pending) {
            self.start_server_search(false, cx);
        }
        cx.notify();
    }

    fn selected_thread_index(&self) -> Option<usize> {
        let id = self.selected_thread_id.as_deref()?;
        self.store.threads.iter().position(|t| t.id == id)
    }

    fn quick_reply_is_blank(&self) -> bool {
        drafts::reply_is_blank(
            self.quick_reply_draft.as_str(),
            &self.quick_reply_attachments,
            self.quick_reply_full.as_ref(),
        )
    }

    fn stash_quick_reply(&mut self) {
        let Some(prev_id) = self.selected_thread_id.clone() else {
            return;
        };
        if self.quick_reply_is_blank() {
            self.quick_reply_stashes.remove(&prev_id);
            self.forget_reply_draft(&prev_id);
        } else {
            let draft = std::mem::take(&mut self.quick_reply_draft);
            let atts = std::mem::take(&mut self.quick_reply_attachments);
            let full = self.quick_reply_full.take();
            self.persist_reply_draft(&prev_id, draft.as_str(), &atts, full.as_ref());
            self.quick_reply_stashes.insert(
                prev_id,
                StashedReply {
                    body: draft,
                    attachments: atts,
                    full,
                },
            );
        }
    }

    fn restore_quick_reply(&mut self, thread_id: &str) {
        if let Some(stashed) = self.quick_reply_stashes.remove(thread_id) {
            self.quick_reply_draft = stashed.body;
            self.quick_reply_attachments = stashed.attachments;
            self.quick_reply_full = stashed.full;
        } else {
            self.quick_reply_draft.clear();
            self.quick_reply_attachments.clear();
            self.quick_reply_full = None;
        }
    }

    fn select_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let was_none = self.selected_thread_id.is_none();
        if self.selected_thread_id.as_deref() != Some(thread_id.as_str()) {
            // A failure from the last conversation does not follow to the next.
            self.errors.retain(|e| e.scope != ErrorScope::Reader);
            self.quotes.clear();
            self.stash_quick_reply();
            self.restore_quick_reply(&thread_id);
            if self.active_input == ActiveInput::QuickReply {
                self.active_input = ActiveInput::None;
            }
            if was_none {
                self.animate_mobile_reader_in(cx);
            }
        }
        let was_unread = self
            .store
            .threads
            .iter()
            .find(|t| t.id == thread_id)
            .map(|t| (t.unread, t.flagged))
            .unwrap_or((false, false));

        self.collapsed_messages.clear();
        if let Some(thread) = self.store.threads.iter().find(|t| t.id == thread_id)
            && thread.messages.len() >= 3
        {
            let last_idx = thread.messages.len() - 1;
            for (i, msg) in thread.messages.iter().enumerate() {
                if i < last_idx && !msg.unread {
                    self.collapsed_messages.insert(msg.id.clone());
                }
            }
        }

        self.selected_thread_id = Some(thread_id.clone());
        self.find_open = false;
        self.find_matches.clear();
        if self.active_input == ActiveInput::Find {
            self.active_input = ActiveInput::None;
        }
        self.hovered_link = None;
        self.allow_remote_images_once = false;
        self.refresh_html_views(cx);
        self.plain_views.clear();
        self.remember_search();
        self.sync_braille_state(cx);

        if was_unread.0 {
            match self.config.mark_read_delay {
                0 => self.mark_thread_read(&thread_id, cx),
                delay if delay > 0 => {
                    // Read once it has stayed open that long.
                    let id = thread_id.clone();
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_secs(delay as u64))
                            .await;
                        let _ = this.update(cx, |app, cx| {
                            if app.selected_thread_id.as_deref() == Some(id.as_str()) {
                                app.mark_thread_read(&id, cx);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                _ => {}
            }
        }
        cx.notify();
    }

    /// Marks a conversation read here and on the server.
    fn mark_thread_read(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(flagged) = self
            .store
            .threads
            .iter()
            .find(|t| t.id == thread_id && t.unread)
            .map(|t| t.flagged)
        else {
            return;
        };
        self.store.mark_read(thread_id);
        if !self.demo_mode {
            self.persist_and_push_flags(thread_id, false, flagged, cx);
        }
    }

    fn close_selected_thread(&mut self, cx: &mut Context<Self>) {
        self.stash_quick_reply();
        self.selected_thread_id = None;
        self.find_open = false;
        self.find_matches.clear();
        self.hovered_link = None;
        self.allow_remote_images_once = false;
        self.collapsed_messages.clear();
        self.quotes.clear();
        self.park_html_views(cx);
        self.plain_views.clear();
        self.active_input = ActiveInput::None;
        self.sync_braille_state(cx);
        cx.notify();
    }

    fn plain_text_of_message(msg: &Message) -> String {
        let mut out = Vec::new();
        for block in &msg.body_blocks {
            match block {
                BodyBlock::Heading(s)
                | BodyBlock::Paragraph(s)
                | BodyBlock::Quote(s)
                | BodyBlock::Code(s) => out.push(s.clone()),
                BodyBlock::BulletList(items) => {
                    for it in items {
                        out.push(format!("- {it}"));
                    }
                }
                BodyBlock::Divider => out.push("---".to_string()),
            }
        }
        out.join("\n\n")
    }

    /// Whether this message's remote images load: blocking is off, the person allowed
    /// them for the thread, or they always load for its sender.
    fn remote_images_allowed(&self, msg: &Message) -> bool {
        !self.config.block_remote_images
            || self.allow_remote_images_once
            || self.sender_images_trusted(&msg.from.email)
    }

    fn sender_images_trusted(&self, email: &str) -> bool {
        let email = email.trim();
        self.config
            .trusted_image_senders
            .iter()
            .any(|t| t.eq_ignore_ascii_case(email))
    }

    /// Always load remote images in mail from `email`.
    fn trust_image_sender(&mut self, email: &str, cx: &mut Context<Self>) {
        let email = email.trim().to_ascii_lowercase();
        if email.is_empty() || self.sender_images_trusted(&email) {
            return;
        }
        self.config.trusted_image_senders.push(email.clone());
        let _ = self.config.save();
        self.refresh_html_views(cx);
        self.set_status(format!("Images from {email} will always load"));
        cx.notify();
    }

    fn html_view_key(&self, msg: &Message) -> HtmlViewKey {
        let dark = self.theme_mode == ThemeMode::Dark;
        HtmlViewKey {
            message_id: msg.id.clone(),
            dark,
            adapted: dark && !self.html_original_colors.contains(&msg.id),
            remote: self.remote_images_allowed(msg),
            quotes: self.html_quote_mode(msg),
        }
    }

    /// Build (or re-activate) the HTML views for the selected thread after a
    /// state change: selection, theme, original colors, remote images.
    fn refresh_html_views(&mut self, cx: &mut Context<Self>) {
        match self.selected_thread_index() {
            Some(idx) => {
                let theme = FilamentTheme::from_mode(self.theme_mode);
                self.ensure_html_views(idx, &theme, cx);
            }
            None => self.park_html_views(cx),
        }
    }

    /// No thread displayed: park every view (they stay cached).
    fn park_html_views(&mut self, cx: &mut Context<Self>) {
        self.set_active_html_views(Vec::new(), cx);
    }

    fn set_active_html_views(&mut self, keys: Vec<HtmlViewKey>, cx: &mut Context<Self>) {
        let (activated, deactivated) = self.html_views.set_active(keys);
        for view in deactivated {
            view.update(cx, |v, cx| {
                v.set_active(false);
                v.clear_selection(cx);
            });
        }
        for view in activated {
            view.update(cx, |v, _| v.set_active(true));
        }
    }

    /// Make sure every HTML message of the thread has a view. Cheap when
    /// nothing changed (no cloning; rendering happens on worker threads), so
    /// it is also safe as a fallback from render for state changes made
    /// elsewhere.
    fn ensure_html_views(
        &mut self,
        thread_idx: usize,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) {
        if !self.config.prefer_html {
            self.park_html_views(cx);
            return;
        }
        let Some(thread) = self.store.threads.get(thread_idx) else {
            return;
        };
        let mut active = Vec::new();
        let mut missing = Vec::new();
        for (i, msg) in thread.messages.iter().enumerate() {
            if msg.raw_html.is_none() || self.collapsed_messages.contains(&msg.id) {
                continue;
            }
            let key = self.html_view_key(msg);
            if !self.html_views.contains(&key) {
                missing.push((i, key.clone()));
            }
            active.push(key);
        }

        let palette = HtmlPalette::from_theme(theme);
        // Original colors on a dark theme sit on white paper, so dark text stays readable.
        let paper = HtmlPalette::from_theme(&FilamentTheme::light());
        let paper_bg = self.config.html_paper_bg;
        let load_cid_parts = !self.demo_mode && self.db.is_some();
        let zoom = self.zoom_scale();
        for (i, key) in missing {
            let msg = &self.store.threads[thread_idx].messages[i];
            let Some(raw_html) = msg.raw_html.clone() else {
                continue;
            };
            let placeholder = Self::html_placeholder(msg, key.quotes);
            let message_id = msg.id.clone();
            let opts = HtmlRenderOptions {
                palette: if key.dark && !key.adapted && paper_bg { paper } else { palette },
                adapt_dark: key.adapted,
                allow_remote_images: key.remote,
                load_cid_parts,
                zoom,
                quotes: key.quotes,
            };
            let view = cx.new(|cx| {
                BlitzHtmlView::new(&message_id, raw_html, placeholder, opts, cx)
            });
            let event_msg_id = message_id.clone();
            let subscription = cx.subscribe(&view, move |this, _view, ev: &HtmlViewEvent, cx| {
                this.handle_html_view_event(&event_msg_id, ev, cx);
            });
            self.html_views.insert(key, view, subscription);
        }

        let active_views: Vec<_> = active
            .iter()
            .filter_map(|k| self.html_views.get(k).cloned())
            .collect();
        for view in active_views {
            view.update(cx, |v, cx| v.set_zoom(zoom, cx));
        }
        self.sync_html_marks(&active, theme, cx);

        self.set_active_html_views(active, cx);
    }

    fn toggle_original_colors(&mut self, message_id: String, cx: &mut Context<Self>) {
        if !self.html_original_colors.remove(&message_id) {
            self.html_original_colors.insert(message_id);
        }
        self.refresh_html_views(cx);
        cx.notify();
    }

    fn toggle_message_collapsed(&mut self, message_id: String, cx: &mut Context<Self>) {
        if !self.collapsed_messages.remove(&message_id) {
            self.collapsed_messages.insert(message_id);
        }
        self.refresh_html_views(cx);
        cx.notify();
    }

    fn handle_html_view_event(
        &mut self,
        message_id: &str,
        ev: &HtmlViewEvent,
        cx: &mut Context<Self>,
    ) {
        match ev {
            HtmlViewEvent::OpenLink(url) => self.open_link(url, cx),
            HtmlViewEvent::Hover(url) => {
                if self.hovered_link != *url {
                    self.hovered_link = url.clone();
                    cx.notify();
                }
            }
            HtmlViewEvent::ContextMenu {
                position,
                link,
                selection,
            } => self.open_html_context_menu(
                *position,
                message_id.to_string(),
                link.clone(),
                selection.clone(),
                cx,
            ),
            HtmlViewEvent::FindResults => self.html_find_results(message_id, cx),
        }
    }

    fn ensure_thread_views(
        &mut self,
        thread_idx: usize,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) {
        self.ensure_html_views(thread_idx, theme, cx);

        let prefer_html = self.config.prefer_html;
        let theme_mode = self.theme_mode;
        let zoom_percent = self.zoom_percent;
        let missing_plain: Vec<(String, Vec<BodyBlock>)> = self.store.threads[thread_idx]
            .messages
            .iter()
            .filter(|msg| {
                !self.collapsed_messages.contains(&msg.id)
                    && !(prefer_html && msg.raw_html.is_some())
            })
            .filter_map(|msg| {
                let pkey = format!("{}|{:?}|{}", msg.id, theme_mode, zoom_percent);
                (!self.plain_views.contains_key(&pkey)).then(|| (pkey, msg.body_blocks.clone()))
            })
            .collect();
        for (pkey, blocks) in missing_plain {
            let mut entities = Vec::new();
            for block in &blocks {
                match block {
                    BodyBlock::Heading(text) => {
                        let t = text.clone();
                        let col = theme.ink;
                        let sel = theme.selection_bg;
                        entities.push(cx.new(|_| {
                            SelectableText::new(t, col, sel, theme.sf(18.0), theme.sf(24.0), true, false)
                        }));
                    }
                    BodyBlock::Paragraph(text) => {
                        let t = text.clone();
                        let col = theme.ink;
                        let sel = theme.selection_bg;
                        entities.push(cx.new(|_| {
                            SelectableText::new(t, col, sel, theme.sf(15.0), theme.sf(23.0), false, false)
                        }));
                    }
                    BodyBlock::Quote(text) => {
                        let t = text.clone();
                        let col = theme.mute;
                        let sel = theme.selection_bg;
                        entities.push(cx.new(|_| {
                            SelectableText::new(t, col, sel, theme.sf(14.0), theme.sf(21.0), false, false)
                        }));
                    }
                    BodyBlock::Code(text) => {
                        let t = text.clone();
                        let col = theme.ink;
                        let sel = theme.selection_bg;
                        entities.push(cx.new(|_| {
                            SelectableText::new(t, col, sel, theme.sf(13.0), theme.sf(19.0), false, true)
                        }));
                    }
                    BodyBlock::BulletList(items) => {
                        for item in items {
                            let t = item.clone();
                            let col = theme.ink;
                            let sel = theme.selection_bg;
                            entities.push(cx.new(|_| {
                                SelectableText::new(t, col, sel, theme.sf(14.0), theme.sf(21.0), false, false)
                            }));
                        }
                    }
                    BodyBlock::Divider => {}
                }
            }
            for (position, view) in entities.iter().enumerate() {
                self.watch_plain_block(pkey.clone(), position, view, cx);
            }
            self.mark_search_matches(&entities, cx);
            self.plain_views.insert(pkey, entities);
        }
    }

    /// Keeps the open conversation while it is still listed. Once it is not (another
    /// folder, account, filter or search, or it left the folder), the reader closes;
    /// nothing is opened in its place. Its quick-reply draft is kept for later.
    fn ensure_valid_selection(&mut self, cx: &mut Context<Self>) {
        self.prune_selection();
        let listed = self.selected_thread_id.as_deref().is_none_or(|current| {
            self.visible_thread_indices()
                .iter()
                .any(|&i| self.store.threads[i].id == current)
        });
        if !listed {
            self.stash_quick_reply();
            self.selected_thread_id = None;
            self.allow_remote_images_once = false;
            self.collapsed_messages.clear();
            self.quotes.clear();
            self.park_html_views(cx);
            self.plain_views.clear();
            if self.active_input == ActiveInput::QuickReply {
                self.active_input = ActiveInput::None;
            }
        }
        self.sync_braille_state(cx);
    }

    /// Runs `f` on the open conversation. If that takes it out of the list (archive,
    /// delete, unflagging under the Flagged filter), opens the conversation that moved
    /// up into its place, or the new last one, so triage carries on down the list.
    fn act_and_advance(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Self, &mut Context<Self>)) {
        let pos = self.selected_thread_id.as_deref().and_then(|id| {
            self.visible_thread_indices()
                .iter()
                .position(|&i| self.store.threads[i].id == id)
        });
        f(self, cx);
        let Some(pos) = pos else { return };
        if self.selected_thread_id.is_some() {
            return;
        }
        let visible = self.visible_thread_indices();
        if let Some(&idx) = visible.get(pos).or(visible.last()) {
            let id = self.store.threads[idx].id.clone();
            self.select_thread(id, cx);
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let visible = self.visible_thread_indices();
        if visible.is_empty() {
            self.close_selected_thread(cx);
            return;
        }
        let current_pos = self.selected_thread_id.as_deref().and_then(|id| {
            visible
                .iter()
                .position(|&idx| self.store.threads[idx].id == id)
        });
        let next_pos = match current_pos {
            Some(pos) => {
                let target = pos as isize + delta;
                target.clamp(0, (visible.len() as isize) - 1) as usize
            }
            None => 0,
        };
        let next_id = self.store.threads[visible[next_pos]].id.clone();
        self.thread_list_scroll
            .scroll_to_item(next_pos, ScrollStrategy::Top);
        self.select_thread(next_id, cx);
    }

    fn zoom_scale(&self) -> f32 {
        f32::from(self.zoom_percent) / 100.0
    }

    fn apply_resolved_theme(&mut self, mode: ThemeMode, cx: &mut Context<Self>) -> bool {
        if self.theme_mode == mode {
            return false;
        }
        self.theme_mode = mode;
        self.refresh_html_views(cx);
        self.plain_views.clear();
        self.sync_braille_state(cx);
        true
    }

    fn set_theme_preference(&mut self, pref: ThemePreference, cx: &mut Context<Self>) {
        let mode = pref.resolve(self.system_appearance);
        if self.theme_pref == pref && self.theme_mode == mode {
            return;
        }
        self.theme_pref = pref;
        self.config.theme = pref.as_config_str().to_string();
        let _ = self.config.save();
        self.apply_resolved_theme(mode, cx);
        let msg = match pref {
            ThemePreference::System => format!("Theme: System ({})", mode.label()),
            _ => format!("Switched to {} theme", mode.label()),
        };
        self.set_status(msg);
        cx.notify();
    }

    fn sync_system_appearance(&mut self, appearance: WindowAppearance, cx: &mut Context<Self>) {
        self.system_appearance = appearance;
        let resolved = self.theme_pref.resolve(appearance);
        if self.apply_resolved_theme(resolved, cx) {
            cx.notify();
        }
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let next = match self.theme_mode.toggle() {
            ThemeMode::Light => ThemePreference::Light,
            ThemeMode::Dark => ThemePreference::Dark,
        };
        self.set_theme_preference(next, cx);
    }

    fn set_zoom_percent(&mut self, zoom: u16, cx: &mut Context<Self>) {
        let zoom = clamp_zoom_percent(zoom);
        if self.zoom_percent == zoom {
            return;
        }
        self.zoom_percent = zoom;
        self.config.zoom = zoom;
        let _ = self.config.save();
        let scale = self.zoom_scale();
        let views: Vec<_> = self.html_views.values().cloned().collect();
        for view in views {
            view.update(cx, |v, cx| v.set_zoom(scale, cx));
        }
        self.plain_views.clear();
        self.set_status(format!("Text size: {zoom}%"));
        cx.notify();
    }

    fn adjust_zoom(&mut self, delta: i16, cx: &mut Context<Self>) {
        let target = i32::from(self.zoom_percent) + i32::from(delta);
        self.set_zoom_percent(target.clamp(0, i32::from(u16::MAX)) as u16, cx);
    }

    fn persist_and_push_flags(
        &self,
        thread_id: &str,
        unread: bool,
        flagged: bool,
        _cx: &mut Context<Self>,
    ) {
        let Some(db) = &self.db else { return };
        let Ok(refs) = db.update_thread_flags(thread_id, unread, flagged) else {
            return;
        };
        for ((account_id, mailbox), uids) in group_by_mailbox(refs) {
            self.submit_imap(
                &account_id,
                ImapCommand::SetFlags {
                    mailbox,
                    uids,
                    unread,
                    flagged,
                },
            );
        }
    }

    fn persist_and_push_move(
        &self,
        thread_id: &str,
        source: &FolderSelection,
        target: FolderRole,
        permanent_delete: bool,
    ) {
        let Some(db) = &self.db else { return };
        let Ok(refs) = db.move_thread_folder(thread_id, source, target, permanent_delete) else {
            return;
        };
        for ((account_id, mailbox), uids) in group_by_mailbox(refs) {
            let cmd = if permanent_delete {
                ImapCommand::Delete { mailbox, uids }
            } else {
                ImapCommand::Move {
                    mailbox,
                    uids,
                    target,
                }
            };
            self.submit_imap(&account_id, cmd);
        }
    }

    /// Queues `cmd` for the account's server, where it waits out being offline,
    /// and wakes the account's IMAP worker (see `offline.rs`).
    fn submit_imap(&self, account_id: &str, cmd: ImapCommand) {
        self.queue_for_server(account_id, cmd);
    }

    fn handle_worker_event(&mut self, event: WorkerEvent, cx: &mut Context<Self>) {
        let label_of = |app: &Self, account_id: &str| {
            app.store
                .account_by_id(account_id)
                .map(|a| a.label.clone())
                .unwrap_or_else(|| account_id.to_string())
        };
        match event {
            WorkerEvent::Failed {
                account_id,
                action,
                detail,
            } => {
                // The server refused it for good (changes it couldn't reach wait
                // in the queue and show above the list instead).
                let label = label_of(self, &account_id);
                self.moving_threads.clear();
                // A rejected sign-in is the account banner's to explain.
                if self.note_account_error(&account_id, &detail) {
                    cx.notify();
                    return;
                }
                self.set_error(format!("Couldn't {action} on {label}: {detail}"));
            }
            WorkerEvent::Queue {
                account_id,
                waiting,
                stalled,
            } => self.queue_changed(account_id, waiting, stalled),
            WorkerEvent::Warning { account_id, detail } => {
                let label = label_of(self, &account_id);
                self.set_error(format!("{label}: {detail}"));
            }
            WorkerEvent::CacheChanged { .. } => {
                self.moving_threads.clear();
                self.reload_store_from_db(cx);
            }
            WorkerEvent::InboxChanged { account_id } => {
                // A stopped watcher's last wait can still report.
                if self.inbox_watchers.contains_key(&account_id) {
                    self.request_sync(SyncScope::Inbox(account_id), false, cx);
                }
            }
        }
        cx.notify();
    }

    /// Starts an INBOX watcher for every account that can sign in, and stops the
    /// watchers of accounts that are gone or need to sign in again.
    fn ensure_inbox_watchers(&mut self) {
        if self.demo_mode {
            return;
        }
        let wanted: Vec<&AccountConfig> = self
            .config
            .accounts
            .iter()
            .filter(|cfg| {
                !matches!(
                    self.store.account_by_id(&cfg.id).map(|a| &a.status),
                    Some(AccountStatus::NeedsAuth(_))
                )
            })
            .collect();
        self.inbox_watchers
            .retain(|id, _| wanted.iter().any(|cfg| cfg.id == *id));
        for cfg in wanted {
            if self.inbox_watchers.contains_key(&cfg.id) {
                continue;
            }
            if let Ok(watcher) = InboxWatcher::spawn(cfg.clone(), self.worker_events.clone()) {
                self.inbox_watchers.insert(cfg.id.clone(), watcher);
            }
        }
    }

    /// Reloads mailboxes and threads from the local cache.
    fn reload_store_from_db(&mut self, cx: &mut Context<Self>) {
        if self.demo_mode {
            return;
        }
        if let Some(db) = &self.db {
            if let Ok(mbs) = db.load_mailboxes() {
                self.store.mailboxes = mbs;
            }
            if let Ok(threads) = db.load_threads() {
                self.store.threads = threads;
            }
        }
        // Before new mail is announced: new mail in a snoozed conversation wakes it.
        self.review_snoozes(cx);
        self.contacts_cache.borrow_mut().take();
        self.ensure_valid_selection(cx);
        let arrived = self.new_mail.take(&self.store);
        crate::desktop::notify_new_mail(cx, &arrived, self.window_focused);
    }

    /// Animates the sync spinner on its own timer while `is_syncing`.
    fn ensure_spinner(&mut self, cx: &mut Context<Self>) {
        if self.spinner_running {
            return;
        }
        self.spinner_running = true;
        self.spinner_frame = 0;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let keep_going = this
                    .update(cx, |app, cx| {
                        if !app.is_syncing && !app.older_loading && !app.search_running {
                            app.spinner_running = false;
                            return false;
                        }
                        app.spinner_frame = (app.spinner_frame + 1) % SPINNER_FRAME_COUNT;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// A sync the user asked for: every folder, with the spinner and a summary.
    fn trigger_sync(&mut self, cx: &mut Context<Self>) {
        self.request_sync(SyncScope::All, true, cx);
    }

    /// Runs a sync now, or queues it behind the one running. A `visible` sync shows
    /// the spinner and a summary; a quiet one (timer, IDLE) speaks up only when new
    /// mail arrives.
    fn request_sync(&mut self, scope: SyncScope, visible: bool, cx: &mut Context<Self>) {
        if self.demo_mode {
            if visible && !self.is_syncing {
                self.is_syncing = true;
                self.set_status("Demo sync · add an account for live IMAP");
                self.ensure_spinner(cx);
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(960))
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.is_syncing = false;
                        app.set_status("Sample inbox ready · open Settings to connect your account");
                        cx.notify();
                    });
                })
                .detach();
            }
            return;
        }
        // Syncs write to the cache: none runs before it is open, and opening
        // it starts the first.
        if !self.cache.is_ready() {
            return;
        }
        if visible && self.is_syncing {
            // Already syncing (or queued) for the user.
            return;
        }
        if visible {
            self.is_syncing = true;
            self.set_status("Syncing accounts & upstream folders…");
            self.ensure_spinner(cx);
            cx.notify();
        }
        if self.sync_running {
            let pending = &mut self.pending_syncs;
            match scope {
                SyncScope::All => pending.all = true,
                SyncScope::Inbox(id) => {
                    if !pending.inboxes.contains(&id) {
                        pending.inboxes.push(id);
                    }
                }
            }
            pending.visible |= visible;
            return;
        }
        self.start_sync(scope, visible, cx);
    }

    fn start_sync(&mut self, scope: SyncScope, visible: bool, cx: &mut Context<Self>) {
        // The server must hear about held archives and deletes first, or the sync
        // would bring those conversations back.
        self.flush_held_moves();
        self.sync_running = true;
        // Timers and watchers don't knock again with a password the server refused;
        // a sync the user asked for does (that is what Retry is).
        let waiting_for_sign_in: Vec<String> = if visible {
            Vec::new()
        } else {
            self.store
                .accounts
                .iter()
                .filter(|a| matches!(a.status, AccountStatus::NeedsAuth(_)))
                .map(|a| a.id.clone())
                .collect()
        };
        let accounts: Vec<AccountConfig> = match &scope {
            SyncScope::All => self.config.accounts.clone(),
            SyncScope::Inbox(id) => self
                .config
                .accounts
                .iter()
                .filter(|a| a.id == *id)
                .cloned()
                .collect(),
        };
        let accounts: Vec<AccountConfig> = accounts
            .into_iter()
            .filter(|a| !waiting_for_sign_in.contains(&a.id))
            .collect();
        let inbox_name = match &scope {
            SyncScope::Inbox(id) => self
                .store
                .mailboxes
                .iter()
                .find(|mb| mb.account_id == *id && mb.role == Some(FolderRole::Inbox))
                .map(|mb| mb.name.clone())
                .unwrap_or_else(|| "INBOX".to_string()),
            SyncScope::All => String::new(),
        };
        let inbox_only = matches!(scope, SyncScope::Inbox(_));
        let sync_limit = self.config.initial_sync_limit.max(10);
        let job = run_blocking("sync", move || {
            let mut statuses = Vec::new();
            let mut total = SyncReport::default();
            let mut first_err = None;

            let mut db = match MailDb::open_default() {
                Ok(db) => db,
                Err(err) => return (statuses, total, Some(format!("SQLite error: {err}"))),
            };

            for cfg in &accounts {
                let secret = match oauth::load_session_secret(cfg) {
                    Ok(secret) => secret,
                    Err(oauth::SessionSecretError::NeedsAuth(msg)) => {
                        statuses.push((cfg.id.clone(), AccountStatus::NeedsAuth(msg)));
                        continue;
                    }
                    Err(oauth::SessionSecretError::Failed(msg)) => {
                        let problem =
                            account_problem::classify_text(&msg, cfg.provider.oauth_only());
                        if first_err.is_none() {
                            first_err = Some(problem.summary(&cfg.label));
                        }
                        statuses.push((cfg.id.clone(), problem.status()));
                        continue;
                    }
                };
                let result = if inbox_only {
                    imap_smtp::sync_single_mailbox(
                        cfg,
                        &secret,
                        &inbox_name,
                        FolderRole::Inbox,
                        &mut db,
                        sync_limit,
                    )
                } else {
                    imap_smtp::sync_account(cfg, &secret, &mut db, sync_limit)
                };
                match result {
                    Ok(report) => {
                        total.add(report);
                        statuses.push((cfg.id.clone(), AccountStatus::Connected));
                    }
                    Err(err) => {
                        // A rejected password becomes `NeedsAuth`, so nothing
                        // retries it in a loop until the person signs in again.
                        let problem = account_problem::classify(&err, cfg.provider.oauth_only());
                        if first_err.is_none() {
                            first_err = Some(problem.summary(&cfg.label));
                        }
                        statuses.push((cfg.id.clone(), problem.status()));
                    }
                }
            }

            (statuses, total, first_err)
        });

        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |app, cx| {
                app.finish_sync(result, visible, cx);
            });
        })
        .detach();
    }

    fn finish_sync(
        &mut self,
        result: Result<(Vec<(String, AccountStatus)>, SyncReport, Option<String>), String>,
        visible: bool,
        cx: &mut Context<Self>,
    ) {
        self.sync_running = false;
        match result {
            Ok((statuses, report, first_err)) => {
                if first_err.is_none() {
                    self.last_synced = Some(std::time::SystemTime::now());
                }
                // The servers that answered can take what is queued for them now.
                let reached: Vec<String> = statuses
                    .iter()
                    .filter(|(_, status)| *status == AccountStatus::Connected)
                    .map(|(id, _)| id.clone())
                    .collect();
                for (acc_id, status) in statuses {
                    if let Some(acc) = self.store.accounts.iter_mut().find(|a| a.id == acc_id) {
                        acc.status = status;
                    }
                }
                self.send_queued_changes(Some(&reached), true);
                self.outbox_accounts_reached(&reached, cx);
                if report.uidvalidity_resets > 0 {
                    // Purged caches start scrollback over.
                    self.older_exhausted.clear();
                }
                let changed = report.fetched
                    + report.flags_updated
                    + report.removed
                    + report.uidvalidity_resets
                    > 0;
                if visible || changed {
                    self.reload_store_from_db(cx);
                }
                if first_err.is_none() {
                    self.upload_pending_drafts();
                }
                if visible {
                    let mut summary = format!(
                        "{} new · {} updated · {} removed",
                        report.fetched, report.flags_updated, report.removed
                    );
                    if report.uidvalidity_resets > 0 {
                        summary.push_str(&format!(
                            " · {} folder(s) reset by server (UIDVALIDITY)",
                            report.uidvalidity_resets
                        ));
                    }
                    match first_err {
                        Some(err) => {
                            self.set_error(format!("Sync finished with error: {err} · {summary}"))
                        }
                        None => {
                            self.set_status(if changed {
                                format!("Synced · {summary}")
                            } else {
                                "Up to date".to_string()
                            });
                        }
                    }
                } else if report.fetched > 0 {
                    self.set_status(format!(
                        "{} new message{}",
                        report.fetched,
                        if report.fetched == 1 { "" } else { "s" }
                    ));
                }
            }
            Err(err) => {
                if visible {
                    self.set_error(format!("Sync failed: {err}"));
                }
            }
        }
        self.ensure_inbox_watchers();

        // Next queued sync; a full sync covers any queued INBOX syncs.
        let mut pending = std::mem::take(&mut self.pending_syncs);
        let next = if pending.all {
            Some(SyncScope::All)
        } else if !pending.inboxes.is_empty() {
            let id = pending.inboxes.remove(0);
            self.pending_syncs.inboxes = std::mem::take(&mut pending.inboxes);
            Some(SyncScope::Inbox(id))
        } else {
            None
        };
        let next_visible = next.is_some() && pending.visible;
        self.is_syncing = next_visible;
        if let Some(scope) = next {
            self.start_sync(scope, next_visible, cx);
        }
        cx.notify();
    }

    /// Server mailboxes behind the open folder that may hold older mail than the
    /// cache. Empty for demo mode, a search, or the virtual Flagged folder.
    fn older_sources(&self) -> Vec<(String, String, FolderRole)> {
        if self.demo_mode || !self.search_query.as_str().trim().is_empty() {
            return Vec::new();
        }
        self.mailboxes_for_selection(&self.folder_selection)
            .into_iter()
            .filter(|(account, mailbox, _)| {
                !self
                    .older_exhausted
                    .contains(&(account.clone(), mailbox.clone()))
            })
            .collect()
    }

    /// The thread list's last row for the open folder, if it has one.
    fn list_footer(&self) -> Option<ListFooter> {
        if !self.demo_mode && !self.search_query.as_str().trim().is_empty() {
            return self.search_footer();
        }
        if self.demo_mode || self.mailboxes_for_selection(&self.folder_selection).is_empty() {
            return None;
        }
        Some(if self.older_loading {
            ListFooter::Loading
        } else if self
            .older_error
            .as_ref()
            .is_some_and(|(sel, _)| *sel == self.folder_selection)
        {
            ListFooter::Failed
        } else if self.older_sources().is_empty() {
            ListFooter::Start
        } else {
            ListFooter::More
        })
    }

    /// The thread list's last row during a search: the server search's state.
    fn search_footer(&self) -> Option<ListFooter> {
        let key = self.search_key()?;
        if self.search_targets().is_empty() {
            return None;
        }
        Some(match self.server_search.as_ref().filter(|s| s.key == key) {
            Some(s) if s.loading => ListFooter::SearchLoading,
            Some(s) if s.error.is_some() => ListFooter::SearchFailed,
            Some(s) if s.mailboxes.iter().any(|m| m.shown < m.uids.len()) => {
                ListFooter::SearchMore
            }
            Some(_) => ListFooter::SearchDone,
            None if self.search_running || self.search_waiting.as_ref() == Some(&key) => {
                ListFooter::SearchLoading
            }
            None => ListFooter::SearchIdle,
        })
    }

    /// A click on the thread list's last row (or the empty list's button).
    fn activate_list_footer(&mut self, footer: ListFooter, cx: &mut Context<Self>) {
        match footer {
            ListFooter::More | ListFooter::Failed => {
                self.older_error = None;
                self.load_older(cx);
            }
            ListFooter::SearchMore => self.load_more_search_results(cx),
            ListFooter::SearchFailed
                if self
                    .server_search
                    .as_ref()
                    .is_some_and(|s| s.more_failed) =>
            {
                self.load_more_search_results(cx);
            }
            ListFooter::SearchIdle | ListFooter::SearchFailed => {
                self.start_server_search(true, cx);
            }
            ListFooter::Loading
            | ListFooter::Start
            | ListFooter::SearchLoading
            | ListFooter::SearchDone => {}
        }
    }

    /// Scrollback: fetches the next batch of older messages for the open folder.
    fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.older_loading {
            return;
        }
        let sources = self.older_sources();
        if sources.is_empty() {
            return;
        }
        let selection = self.folder_selection.clone();
        let accounts = self.config.accounts.clone();
        self.older_loading = true;
        self.older_error = None;
        self.ensure_spinner(cx);
        cx.notify();
        let job = run_blocking("scrollback", move || {
            let mut db = MailDb::open_default().map_err(|e| format!("SQLite error: {e}"))?;
            let mut results = Vec::new();
            let mut first_err: Option<String> = None;
            for (account_id, mailbox, role) in sources {
                let Some(cfg) = accounts.iter().find(|a| a.id == account_id) else {
                    continue;
                };
                let batch = oauth::load_session_secret(cfg)
                    .map_err(|e| e.to_string())
                    .and_then(|secret| {
                        imap_smtp::fetch_older_messages(
                            cfg,
                            &secret,
                            &mailbox,
                            role,
                            &mut db,
                            OLDER_BATCH,
                        )
                        .map_err(|e| format!("{e:#}"))
                    });
                match batch {
                    Ok(batch) => results.push((account_id, mailbox, batch)),
                    Err(err) => {
                        first_err.get_or_insert(format!("{}: {err}", cfg.label));
                    }
                }
            }
            Ok::<_, String>((results, first_err))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.older_loading = false;
                match result {
                    Ok((results, first_err)) => {
                        let fetched: usize = results.iter().map(|(_, _, b)| b.fetched).sum();
                        for (account_id, mailbox, batch) in results {
                            if batch.exhausted {
                                app.older_exhausted.insert((account_id, mailbox));
                            }
                        }
                        if fetched > 0 {
                            app.reload_store_from_db(cx);
                            app.set_status(format!(
                                "Loaded {fetched} older message{}",
                                if fetched == 1 { "" } else { "s" }
                            ));
                        }
                        if let Some(err) = first_err {
                            app.set_error(format!("Could not load older messages: {err}"));
                            app.older_error = Some((selection, err));
                        }
                    }
                    Err(err) => {
                        app.set_error(format!("Could not load older messages: {err}"));
                        app.older_error = Some((selection, err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_custom_folder(
        &mut self,
        account_id: String,
        mailbox_name: String,
        cx: &mut Context<Self>,
    ) {
        self.folder_selection = FolderSelection::Custom {
            account_id: account_id.clone(),
            mailbox_name: mailbox_name.clone(),
        };
        self.search_scope_changed(cx);
        self.ensure_valid_selection(cx);

        // If no cached messages for this custom folder yet and not in demo mode, sync it on demand
        let has_cached = self.store.threads.iter().any(|t| {
            t.account_id == account_id && t.imap_mailbox.as_deref() == Some(mailbox_name.as_str())
        });
        if !self.demo_mode
            && !has_cached
            && let Some(cfg) = self
                .config
                .accounts
                .iter()
                .find(|a| a.id == account_id)
                .cloned()
        {
            let limit = self.config.initial_sync_limit.min(35);
            self.set_status(format!("Syncing folder {mailbox_name}…"));
            cx.notify();
            let job = run_blocking("folder-sync", move || {
                match (oauth::load_session_secret(&cfg), MailDb::open_default()) {
                    (Ok(secret), Ok(mut db)) => imap_smtp::sync_single_mailbox(
                        &cfg,
                        &secret,
                        &mailbox_name,
                        FolderRole::Custom,
                        &mut db,
                        limit,
                    )
                    .map_err(|e| format!("{e:#}")),
                    (Err(err), _) => Err(err.to_string()),
                    (_, Err(e)) => Err(e.to_string()),
                }
            });
            cx.spawn(async move |this, cx| {
                let res = job.await.and_then(|r| r);
                let _ = this.update(cx, |app, cx| {
                    match res {
                        Ok(report) => {
                            app.reload_store_from_db(cx);
                            app.set_status(format!("Folder synced ({} message(s))", report.fetched));
                        }
                        Err(err) => {
                            app.set_error(format!("Folder sync failed: {err}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        cx.notify();
    }

    /// Important, Outbox, Junk, and Notes only get a short pass during account
    /// sync. Opening one that still has nothing cached fetches it.
    fn sync_role_if_empty(&mut self, role: FolderRole, cx: &mut Context<Self>) {
        if self.demo_mode || !role.loads_on_open() {
            return;
        }
        let scoped = self.active_account.clone();
        let has_mail = self.store.threads.iter().any(|t| {
            scoped.as_deref().is_none_or(|id| id == t.account_id) && t.in_folder(role)
        });
        if has_mail {
            return;
        }
        let targets: Vec<(AccountConfig, String)> = self
            .store
            .mailboxes
            .iter()
            .filter(|mb| mb.role == Some(role))
            .filter(|mb| scoped.as_deref().is_none_or(|id| id == mb.account_id))
            .filter_map(|mb| {
                self.config
                    .accounts
                    .iter()
                    .find(|a| a.id == mb.account_id)
                    .cloned()
                    .map(|cfg| (cfg, mb.name.clone()))
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        let limit = self.config.initial_sync_limit.min(40);
        self.set_status(format!("Syncing {}…", role.display_name()));
        cx.notify();
        let job = run_blocking("role-sync", move || {
            let mut fetched = 0usize;
            let mut first_err: Option<String> = None;
            for (cfg, mailbox) in &targets {
                match (oauth::load_session_secret(cfg), MailDb::open_default()) {
                    (Ok(secret), Ok(mut db)) => {
                        match imap_smtp::sync_single_mailbox(
                            cfg, &secret, mailbox, role, &mut db, limit,
                        ) {
                            Ok(report) => fetched += report.fetched,
                            Err(err) => {
                                if first_err.is_none() {
                                    first_err = Some(format!("{err:#}"));
                                }
                            }
                        }
                    }
                    (Err(err), _) => {
                        if first_err.is_none() {
                            first_err = Some(err.to_string());
                        }
                    }
                    (_, Err(err)) => {
                        if first_err.is_none() {
                            first_err = Some(err.to_string());
                        }
                    }
                }
            }
            match first_err {
                Some(err) if fetched == 0 => Err(err),
                other => Ok((fetched, other)),
            }
        });
        cx.spawn(async move |this, cx| {
            let res = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok((fetched, err)) => {
                        app.reload_store_from_db(cx);
                        match err {
                            Some(err) => {
                                app.set_error(format!("Synced {fetched} message(s); {err}"))
                            }
                            None => app.set_status(format!(
                                "Synced {fetched} message{}",
                                if fetched == 1 { "" } else { "s" }
                            )),
                        }
                    }
                    Err(err) => {
                        app.set_error(format!("Could not sync {}: {err}", role.display_name()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn archive_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_thread_id.clone() else {
            return;
        };
        let source = self.action_source(&id);
        let undo = self.begin_undoable_move(&id);
        if self.store.archive_thread(&id, &source) {
            let undo = self.hold_move(undo, &id, &source, FolderRole::Archive);
            self.finish_move_status("Archived conversation", undo);
            self.ensure_valid_selection(cx);
            cx.notify();
        }
    }

    /// What `hold_move` needs from before a move: the cached rows (or, in the sample
    /// inbox, the conversation itself).
    fn begin_undoable_move(
        &self,
        thread_id: &str,
    ) -> (Vec<mail_core::RowState>, Option<mail_core::Thread>) {
        if self.demo_mode {
            let snapshot = self.store.threads.iter().find(|t| t.id == thread_id).cloned();
            return (Vec::new(), snapshot);
        }
        let rows = self
            .db
            .as_ref()
            .and_then(|db| db.thread_row_states(thread_id).ok())
            .unwrap_or_default();
        (rows, None)
    }

    /// Writes a move to the cache now and keeps the server commands back until the
    /// Undo window passes. `None` when there is nothing to undo.
    fn hold_move(
        &self,
        before: (Vec<mail_core::RowState>, Option<mail_core::Thread>),
        thread_id: &str,
        source: &FolderSelection,
        target: FolderRole,
    ) -> Option<UndoAction> {
        let (rows, snapshot) = before;
        if self.demo_mode {
            return snapshot.map(|snapshot| UndoAction::Move {
                thread_id: thread_id.to_string(),
                rows,
                held: Vec::new(),
                snapshot: Some(Box::new(snapshot)),
            });
        }
        let db = self.db.as_ref()?;
        let refs = db.move_thread_folder(thread_id, source, target, false).ok()?;
        let held = group_by_mailbox(refs)
            .into_iter()
            .map(|((account_id, mailbox), uids)| {
                (
                    account_id,
                    ImapCommand::Move {
                        mailbox,
                        uids,
                        target,
                    },
                )
            })
            .collect();
        Some(UndoAction::Move {
            thread_id: thread_id.to_string(),
            rows,
            held,
            snapshot: None,
        })
    }

    fn finish_move_status(&mut self, text: &str, undo: Option<UndoAction>) {
        match undo {
            Some(undo) => self.set_status_undo(text, undo),
            None => self.set_status(text),
        }
    }

    /// Moves the selected conversation to Trash. In Trash, where deleting removes
    /// it from the server for good, asks first.
    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_thread_id.clone() else {
            return;
        };
        let source = self.action_source(&id);
        if source == FolderSelection::Role(FolderRole::Trash) {
            self.pending_permanent_delete = Some((id, source));
            self.active_input = ActiveInput::None;
            cx.notify();
            return;
        }
        self.delete_thread_now(&id, &source, cx);
    }

    /// On the desktop layout, opens the next conversation when the open one was the
    /// one deleted; the mobile layout returns to the list, as for any delete.
    fn confirm_permanent_delete(&mut self, cx: &mut Context<Self>) {
        if let Some((id, source)) = self.pending_permanent_delete.take() {
            if self.mobile_layout {
                self.delete_thread_now(&id, &source, cx);
            } else {
                self.act_and_advance(cx, |this, cx| this.delete_thread_now(&id, &source, cx));
            }
        }
        cx.notify();
    }

    fn delete_thread_now(&mut self, id: &str, source: &FolderSelection, cx: &mut Context<Self>) {
        let was_trash = *source == FolderSelection::Role(FolderRole::Trash);
        let before = (!was_trash).then(|| self.begin_undoable_move(id));
        if self.store.delete_thread(id, source) {
            if was_trash {
                if !self.demo_mode {
                    self.persist_and_push_move(id, source, FolderRole::Trash, true);
                }
                self.set_status("Deleted conversation permanently");
            } else {
                let undo = before.and_then(|b| self.hold_move(b, id, source, FolderRole::Trash));
                self.finish_move_status("Moved conversation to Trash", undo);
            }
            self.ensure_valid_selection(cx);
            cx.notify();
        }
    }

    fn render_delete_confirm(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let subject = self
            .pending_permanent_delete
            .as_ref()
            .and_then(|(id, _)| self.store.threads.iter().find(|t| t.id == *id))
            .map(|t| t.subject.clone())
            .unwrap_or_default();
        let detail = if subject.trim().is_empty() {
            "This conversation will be removed from the server. This can't be undone.".to_string()
        } else {
            format!(
                "\u{201c}{}\u{201d} will be removed from the server. This can't be undone.",
                subject.trim()
            )
        };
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
                            .child("Delete permanently?"),
                    )
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(14.0))
                            .line_height(theme.sz(20.0))
                            .child(detail),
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
                            "btn-delete-cancel",
                            "Cancel",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_permanent_delete = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        fl_button(
                            "btn-delete-confirm",
                            "Delete permanently",
                            None,
                            ButtonVariant::Danger,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_permanent_delete(cx))),
                    ),
            )
            .into_any_element()
    }

    fn toggle_flag_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_thread_id.clone() else {
            return;
        };
        let was_unread = self
            .store
            .threads
            .iter()
            .find(|t| t.id == id)
            .is_some_and(|t| t.unread);
        if let Some(flagged) = self.store.toggle_flagged(&id) {
            if !self.demo_mode {
                let unread = self
                    .store
                    .threads
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.unread)
                    .unwrap_or(false);
                self.persist_and_push_flags(&id, unread, flagged, cx);
            }
            let text = if flagged { "Flagged conversation" } else { "Cleared flag" };
            self.set_status_undo(
                text,
                UndoAction::Flags {
                    thread_id: id.clone(),
                    unread: was_unread,
                    flagged: !flagged,
                },
            );
            self.ensure_valid_selection(cx);
            cx.notify();
        }
    }

    fn toggle_unread_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_thread_id.clone() else {
            return;
        };
        let was_flagged = self
            .store
            .threads
            .iter()
            .find(|t| t.id == id)
            .is_some_and(|t| t.flagged);
        if let Some(unread) = self.store.toggle_unread(&id) {
            if !self.demo_mode {
                let flagged = self
                    .store
                    .threads
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.flagged)
                    .unwrap_or(false);
                self.persist_and_push_flags(&id, unread, flagged, cx);
            }
            self.set_status_undo(
                if unread { "Marked unread" } else { "Marked read" },
                UndoAction::Flags {
                    thread_id: id.clone(),
                    unread: !unread,
                    flagged: was_flagged,
                },
            );
            cx.notify();
        }
    }

    fn send_quick_reply_with(&mut self, checked: bool, cx: &mut Context<Self>) {
        let Some(id) = self.selected_thread_id.clone() else {
            return;
        };
        let typed = self.quick_reply_draft.as_str().trim().to_string();
        if typed.is_empty() && self.quick_reply_attachments.is_empty() && self.quick_reply_full.is_none() {
            return;
        }
        let Some(outgoing) = self.outgoing_quick_reply(&id, &typed) else {
            self.set_error_in(
                ErrorScope::Reader,
                "Reply NOT sent: no recipient or account found for this conversation",
            );
            cx.notify();
            return;
        };
        if let Err(err) = validate_compose(
            &outgoing.to,
            &outgoing.cc,
            &outgoing.bcc,
            &outgoing.body,
            !self.quick_reply_attachments.is_empty(),
        ) {
            self.set_error_in(ErrorScope::Reader, format!("Reply NOT sent: {}", err.message));
            cx.notify();
            return;
        }
        if let Err(err) = validate_attachment_paths(&self.quick_reply_attachments) {
            self.set_error_in(ErrorScope::Reader, format!("Reply NOT sent: {err}"));
            cx.notify();
            return;
        }
        if !checked && self.ask_before_sending(SendCheckTarget::QuickReply, &typed, cx) {
            return;
        }

        let cfg = if self.demo_mode {
            None
        } else {
            match self.config.accounts.iter().find(|a| a.id == outgoing.account_id).cloned() {
                Some(cfg) => Some(cfg),
                None => {
                    self.set_error_in(
                        ErrorScope::Reader,
                        "Reply NOT sent: no account found for this conversation",
                    );
                    cx.notify();
                    return;
                }
            }
        };

        let attachments = self.quick_reply_attachments.clone();
        let full = self.quick_reply_full.clone();
        let att_metas = imap_smtp::attachment_meta_from_paths(&attachments);

        // Optimistic: the reply shows in the thread right away; if SMTP
        // fails, the store is reloaded from the DB (dropping it) and the
        // text and attachments are restored. A quote-only body has nothing
        // new to show above the message it answers.
        let appended = self.store.append_reply_with_attachments(&id, &typed, att_metas);
        if appended.is_none() && self.store.threads.iter().all(|t| t.id != id) {
            self.set_error_in(ErrorScope::Reader, "Reply NOT sent: that conversation is no longer open");
            cx.notify();
            return;
        }
        if appended.is_some() {
            self.stamp_sent_from(&id, &outgoing.account_id, &outgoing.from);
        }

        self.quick_reply_draft.clear();
        self.quick_reply_attachments.clear();
        self.quick_reply_full = None;
        self.quick_reply_stashes.remove(&id);
        self.forget_reply_draft(&id);
        self.active_input = ActiveInput::None;

        if self.demo_mode {
            let account_label = self
                .selected_thread_index()
                .and_then(|idx| self.store.account_by_id(&self.store.threads[idx].account_id))
                .map(|a| a.label.as_str())
                .unwrap_or("mail");
            self.set_status(format!("Reply queued via {account_label} (demo)"));
            cx.notify();
            return;
        }

        let Some(cfg) = cfg else {
            return;
        };
        let split = mail_core::drafts::split_recipients;
        let body_html = outgoing.rich_html.then(|| email_html(&outgoing.body));
        let draft = SendDraft {
            account_id: cfg.id.clone(),
            to: split(&outgoing.to),
            cc: split(&outgoing.cc),
            bcc: split(&outgoing.bcc),
            subject: outgoing.subject,
            body_text: outgoing.body,
            body_html,
            attachments: attachments.clone(),
            references: outgoing.references,
            in_reply_to: outgoing.in_reply_to,
            identity: cfg.alias_identity(&outgoing.from),
            calendar: None,
        };
        let origin = SendOrigin::QuickReply {
            thread_id: id,
            thread_key: outgoing.thread_key,
            body: typed,
            attachments,
            full,
        };
        cx.notify();
        self.queue_send(cfg, draft, origin, cx);
    }

    fn focus_quick_reply(&mut self, cx: &mut Context<Self>) {
        self.active_input = ActiveInput::QuickReply;
        self.reply_scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Expands the reply box into the full composer, or returns an expanded
    /// reply to the box. A composer that was not opened from a reply is left
    /// alone.
    fn toggle_reply_composer(&mut self, cx: &mut Context<Self>) {
        if self.show_onboarding || self.dialog_open() {
            return;
        }
        if self.compose_open {
            if self.compose_reply_thread.is_some() {
                self.collapse_reply_composer(true, cx);
            }
            return;
        }
        self.expand_quick_reply(cx);
    }

    /// The plain reply this conversation would send: one recipient and a Re: subject.
    fn plain_reply_fields(&self, thread_id: &str) -> Option<(String, String, String)> {
        let thread = self.store.threads.iter().find(|t| t.id == thread_id)?;
        let self_emails = self.store.self_emails(&thread.account_id);
        let to = thread.reply_target(&self_emails).map(|a| a.email).unwrap_or_default();
        let subject = if thread.subject.to_ascii_lowercase().starts_with("re:") {
            thread.subject.clone()
        } else {
            format!("Re: {}", thread.subject)
        };
        Some((thread.account_id.clone(), to, subject))
    }

    /// What sending the reply box would produce, including a trip through the
    /// full composer.
    fn outgoing_quick_reply(&self, thread_id: &str, typed: &str) -> Option<OutgoingReply> {
        let thread = self.store.threads.iter().find(|t| t.id == thread_id)?;
        let thread_key = thread_id.split_once("::").map(|(_, k)| k.to_string());
        if let Some(full) = &self.quick_reply_full {
            let body = match &full.suffix {
                Some(suffix) => format!("{typed}{suffix}"),
                None => typed.to_string(),
            };
            let subject = if full.subject.trim().is_empty() {
                "(no subject)".to_string()
            } else {
                full.subject.trim().to_string()
            };
            return Some(OutgoingReply {
                account_id: full.account_id.clone(),
                from: full.from.clone(),
                to: full.to.clone(),
                cc: full.cc.clone(),
                bcc: full.bcc.clone(),
                subject,
                body,
                rich_html: full.rich_html,
                in_reply_to: full.in_reply_to.clone(),
                references: full.references.clone(),
                thread_key,
            });
        }
        let self_emails = self.store.self_emails(&thread.account_id);
        let to = thread.reply_target(&self_emails).map(|a| a.email).unwrap_or_default();
        if to.is_empty() {
            return None;
        }
        let subject = if thread.subject.to_ascii_lowercase().starts_with("re:") {
            thread.subject.clone()
        } else {
            format!("Re: {}", thread.subject)
        };
        let (in_reply_to, references) = thread.reply_headers();
        Some(OutgoingReply {
            account_id: thread.account_id.clone(),
            from: self.thread_reply_from(thread_id),
            to,
            cc: String::new(),
            bcc: String::new(),
            subject,
            body: self.quick_reply_outgoing_body(thread_id, typed),
            rich_html: false,
            in_reply_to,
            references,
            thread_key,
        })
    }

    fn expand_quick_reply(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected_thread_id.clone() else {
            return;
        };
        if self.compose_reply_thread.as_deref() == Some(thread_id.as_str()) && self.compose_open {
            return;
        }
        if self.compose_open {
            self.park_open_compose(cx);
        }
        // Parking another expanded reply can move the selection. Expand the
        // conversation that is open now.
        let Some(thread_id) = self.selected_thread_id.clone() else {
            return;
        };
        let Some((account_id, to, subject)) = self.plain_reply_fields(&thread_id) else {
            return;
        };
        let (in_reply_to, references) = self
            .store
            .threads
            .iter()
            .find(|t| t.id == thread_id)
            .map(|t| t.reply_headers())
            .unwrap_or((None, Vec::new()));

        let typed = self.quick_reply_draft.as_str().to_string();
        let attachments = self.quick_reply_attachments.clone();
        let existing = self.quick_reply_full.clone();

        self.palette_open = false;
        self.add_account_open = false;
        self.about_open = false;
        self.close_settings();
        self.compose_open = true;
        self.ensure_spell_checker(cx);
        self.compose_kind = ComposeKind::Reply;
        self.compose_reply_thread = Some(thread_id.clone());
        self.compose_draft = None;
        self.compose_saved = None;
        self.compose_error = None;
        self.compose_discard_prompt = false;

        let (body, suffix, cursor) = if let Some(full) = &existing {
            self.compose_account_id = full.account_id.clone();
            self.compose_to.set_text(&full.to);
            self.compose_cc.set_text(&full.cc);
            self.compose_bcc.set_text(&full.bcc);
            self.compose_show_cc = full.show_cc || !full.cc.trim().is_empty();
            self.compose_show_bcc = full.show_bcc || !full.bcc.trim().is_empty();
            self.compose_subject.set_text(&full.subject);
            self.compose_in_reply_to = full.in_reply_to.clone();
            self.compose_references = full.references.clone();
            self.compose_rich_html = full.rich_html;
            match &full.suffix {
                Some(suffix) => {
                    let body = format!("{typed}{suffix}");
                    let cursor = typed.len();
                    (body, Some(suffix.clone()), cursor)
                }
                None => (typed.clone(), None, 0),
            }
        } else {
            self.compose_account_id = account_id;
            self.compose_to.set_text(to);
            self.compose_cc.clear();
            self.compose_bcc.clear();
            self.compose_show_cc = false;
            self.compose_show_bcc = false;
            self.compose_subject.set_text(subject);
            self.compose_in_reply_to = in_reply_to;
            self.compose_references = references;
            let outgoing = self.quick_reply_outgoing_body(&thread_id, &typed);
            let suffix = outgoing.strip_prefix(&typed).unwrap_or("").to_string();
            let body = format!("{typed}{suffix}");
            let cursor = typed.len();
            (body, Some(suffix), cursor)
        };
        self.compose_reply_suffix = suffix;
        let from = match &existing {
            Some(full) => full.from.clone(),
            None => self.thread_reply_from(&thread_id),
        };
        let signature = self.identity_signature_block(&self.compose_account_id, &from);
        let tail = self
            .compose_reply_suffix
            .as_deref()
            .map(|s| identities::tail_after_signature(s, signature.as_deref()));
        self.begin_compose_sender(from, tail);
        self.compose_reply_opened_rich = self.compose_rich_html;
        self.compose_body.set_text(body);
        self.compose_body.buffer.place_cursor(cursor, false);
        self.compose_attachments = attachments;
        self.compose_fields_scroll.set_offset(point(px(0.0), px(0.0)));
        self.mark_compose_baseline();
        self.active_input = ActiveInput::ComposeBody;
        cx.notify();
    }

    /// Puts the open composer back into the reply box.
    ///
    /// `focus_thread` selects that conversation again. Parking the composer to
    /// open a different message passes false, so the selection stays put.
    fn collapse_reply_composer(&mut self, focus_thread: bool, cx: &mut Context<Self>) {
        let Some(thread_id) = self.compose_reply_thread.clone() else {
            return;
        };
        self.compose_discard_prompt = false;
        let returned = self.capture_expanded_reply();
        self.install_returned_reply(&thread_id, returned);
        // A send keeps an edited reply in Drafts until it goes out. Back in the
        // reply box, that copy would be a second message.
        if let Some((account, row)) = self.compose_draft.take() {
            self.remove_draft(&account, &row, Some(cx));
        }
        self.clear_compose();
        if focus_thread && self.selected_thread_id.as_deref() != Some(thread_id.as_str()) {
            self.select_thread(thread_id.clone(), cx);
        }
        if self.selected_thread_id.as_deref() == Some(thread_id.as_str()) {
            self.active_input = ActiveInput::QuickReply;
            self.reply_scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    /// The reply box contents implied by the open full composer.
    fn capture_expanded_reply(&self) -> ReturnedReply {
        let thread_id = self.compose_reply_thread.as_deref().unwrap_or("");
        let (typed, suffix) =
            drafts::collapse_reply_text(self.compose_body.buffer.as_str(), self.compose_reply_suffix.as_deref());
        let verbatim = suffix.is_none();
        let format_changed = self.compose_rich_html != self.compose_reply_opened_rich;
        let headers_differ = match self.plain_reply_fields(thread_id) {
            Some((account, to, subject)) => drafts::reply_headers_differ(
                &self.compose_account_id,
                self.compose_to.as_str(),
                self.compose_cc.as_str(),
                self.compose_bcc.as_str(),
                self.compose_subject.as_str(),
                &account,
                &to,
                &subject,
            ) || !mail_core::identity::same_address(
                &self.compose_sender.email,
                &self.thread_reply_from(thread_id),
            ),
            None => true,
        };
        let keep = drafts::keep_expanded_reply(
            verbatim,
            headers_differ,
            format_changed,
            typed.trim().is_empty(),
            !self.compose_attachments.is_empty(),
        );
        let full = keep.then(|| ReplyCompose {
            account_id: self.compose_account_id.clone(),
            to: self.compose_to.as_str().to_string(),
            cc: self.compose_cc.as_str().to_string(),
            bcc: self.compose_bcc.as_str().to_string(),
            show_cc: self.compose_show_cc,
            show_bcc: self.compose_show_bcc,
            subject: self.compose_subject.as_str().to_string(),
            rich_html: self.compose_rich_html,
            in_reply_to: self.compose_in_reply_to.clone(),
            references: self.compose_references.clone(),
            suffix,
            from: self.compose_sender.email.clone(),
        });
        ReturnedReply {
            body: typed,
            attachments: self.compose_attachments.clone(),
            full,
        }
    }

    /// Stores `returned` as the reply for `thread_id` and writes it to the cache.
    fn install_returned_reply(&mut self, thread_id: &str, returned: ReturnedReply) {
        if drafts::reply_is_blank(&returned.body, &returned.attachments, returned.full.as_ref()) {
            self.clear_quick_reply_thread(thread_id);
            return;
        }
        if self.selected_thread_id.as_deref() == Some(thread_id) {
            self.quick_reply_draft.set_text(returned.body.clone());
            self.quick_reply_attachments = returned.attachments.clone();
            self.quick_reply_full = returned.full.clone();
        } else {
            self.quick_reply_stashes.insert(
                thread_id.to_string(),
                StashedReply {
                    body: TextBuffer::from_text(returned.body.clone()),
                    attachments: returned.attachments.clone(),
                    full: returned.full.clone(),
                },
            );
        }
        self.persist_reply_draft(
            thread_id,
            &returned.body,
            &returned.attachments,
            returned.full.as_ref(),
        );
    }

    /// Drops the reply box copy. Used when the message is sent, discarded, or
    /// saved as its own draft.
    fn clear_quick_reply_thread(&mut self, thread_id: &str) {
        self.quick_reply_stashes.remove(thread_id);
        self.forget_reply_draft(thread_id);
        if self.selected_thread_id.as_deref() == Some(thread_id) {
            self.quick_reply_draft.clear();
            self.quick_reply_attachments.clear();
            self.quick_reply_full = None;
        }
    }

    /// The expanded reply is now an ordinary draft message, not the reply box.
    fn detach_expanded_reply(&mut self) {
        if let Some(thread) = self.compose_reply_thread.clone() {
            self.clear_quick_reply_thread(&thread);
            self.compose_reply_thread = None;
            self.compose_reply_suffix = None;
            if self.compose_kind == ComposeKind::Reply {
                self.compose_kind = ComposeKind::Draft;
            }
        }
    }

    fn attach_paths_to_quick_reply(
        &mut self,
        paths: Vec<PathBuf>,
        focus: bool,
        cx: &mut Context<Self>,
    ) {
        if self.selected_thread_id.is_none() {
            return;
        }
        let result = add_attachment_paths(&mut self.quick_reply_attachments, paths);
        let added = result.added;
        if let Some((msg, is_err)) = summarize_added_attachments(result, sandboxed()) {
            if is_err {
                self.set_error_in(ErrorScope::Reader, msg);
            } else {
                self.set_status(msg);
            }
        }
        if focus && (added > 0 || !self.quick_reply_attachments.is_empty()) {
            self.active_input = ActiveInput::QuickReply;
            self.reply_scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    fn attach_paths_to_compose(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let result = add_attachment_paths(&mut self.compose_attachments, paths);
        let added = result.added;
        if added > 0
            && self
                .compose_error
                .as_ref()
                .is_some_and(|e| e.field == Some(ComposeField::Body) || e.field.is_none())
        {
            self.compose_error = None;
        }
        if let Some((msg, is_err)) = summarize_added_attachments(result, sandboxed()) {
            if is_err {
                self.set_error_in(ErrorScope::Compose, msg);
            } else {
                self.set_status(msg);
            }
        }
        cx.notify();
    }

    fn pick_quick_reply_attachments(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files to reply".into()),
        });
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok(Some(paths))) => {
                let _ = this.update(cx, |app, cx| {
                    app.attach_paths_to_quick_reply(paths, true, cx);
                });
            }
            Ok(Err(err)) => {
                let _ = this.update(cx, |app, cx| {
                    app.set_error_in(ErrorScope::Reader, format!("Could not open file picker: {err}"));
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    fn open_compose(&mut self, cx: &mut Context<Self>) {
        self.close_drawer(cx);
        self.palette_open = false;
        self.add_account_open = false;
        self.about_open = false;
        self.close_settings();
        let fresh = !self.compose_open;
        if fresh {
            self.clear_compose();
            self.compose_kind = ComposeKind::New;
        }
        self.compose_open = true;
        self.ensure_spell_checker(cx);
        if let Some(acc) = self.active_account.clone() {
            if fresh {
                self.compose_account_id = acc;
            } else if acc != self.compose_account_id {
                self.set_compose_from(acc, String::new(), cx);
            }
        }
        if fresh {
            self.begin_compose_sender(String::new(), Some(String::new()));
        }
        if fresh && let Some(sig) = self.signature_block(&self.compose_account_id, "") {
            self.compose_body.set_text(format!("\n\n{sig}"));
        }
        self.mark_compose_baseline();
        self.active_input = ActiveInput::ComposeTo;
        cx.notify();
    }

    /// Hash of everything the person can change in the composer.
    fn compose_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.compose_account_id.hash(&mut h);
        self.compose_sender.email.to_ascii_lowercase().hash(&mut h);
        // A separator after the last chip is no edit.
        recipients::canonical(self.compose_to.as_str()).hash(&mut h);
        recipients::canonical(self.compose_cc.as_str()).hash(&mut h);
        recipients::canonical(self.compose_bcc.as_str()).hash(&mut h);
        self.compose_subject.as_str().hash(&mut h);
        self.compose_body.buffer.as_str().hash(&mut h);
        self.compose_attachments.hash(&mut h);
        h.finish()
    }

    /// Records the composer as just opened, so closing it unchanged asks nothing.
    fn mark_compose_baseline(&mut self) {
        self.compose_baseline = Some(self.compose_fingerprint());
        self.compose_discard_prompt = false;
        self.compose_error = None;
    }

    /// The message has edits that closing would lose. A composer reopened after a
    /// failed send has no baseline and counts as edited when it holds anything.
    fn compose_dirty(&self) -> bool {
        match self.compose_baseline {
            Some(baseline) => self.compose_fingerprint() != baseline,
            None => {
                !(self.compose_to.as_str().trim().is_empty()
                    && self.compose_cc.as_str().trim().is_empty()
                    && self.compose_bcc.as_str().trim().is_empty()
                    && self.compose_subject.as_str().trim().is_empty()
                    && self.compose_body.buffer.as_str().trim().is_empty()
                    && self.compose_attachments.is_empty())
            }
        }
    }

    /// Cancel, Esc, Ctrl+W or a click outside the composer: closes an unchanged
    /// message, asks before discarding an edited one, and while asking, goes back
    /// to the message. On a phone it is Back, which keeps an edited message as a
    /// draft instead of asking.
    fn request_close_compose(&mut self, cx: &mut Context<Self>) {
        if self.mobile_layout && !self.compose_discard_prompt {
            // A phone keeps what was written, as its mail apps do.
            self.phone_compose_back(cx);
            return;
        }
        if self.compose_discard_prompt {
            self.compose_discard_prompt = false;
        } else if self.compose_dirty() {
            self.compose_discard_prompt = true;
        } else {
            self.clear_compose();
        }
        cx.notify();
    }

    fn open_reply_all_compose(&mut self, cx: &mut Context<Self>) {
        self.open_reply_to_message(None, true, cx);
    }

    fn open_forward_compose(&mut self, cx: &mut Context<Self>) {
        self.open_forward_message(None, cx);
    }

    /// Reopens a saved draft message (including any cached attachments) in the
    /// composer so the user can keep editing or send it.
    fn open_draft_in_compose(&mut self, msg_id: String, cx: &mut Context<Self>) {
        let Some((account_id, msg)) = self
            .store
            .threads
            .iter()
            .find_map(|t| {
                t.messages
                    .iter()
                    .find(|m| m.id == msg_id)
                    .map(|m| (t.account_id.clone(), m.clone()))
            })
        else {
            return;
        };
        let (to_text, cc_text, bcc_text, body) = self.draft_fields(&msg);
        let subject = if msg.subject == "(no subject)" {
            String::new()
        } else {
            msg.subject.clone()
        };
        let attachments = self.materialize_message_attachments(&msg);

        self.park_open_compose(cx);
        self.palette_open = false;
        self.add_account_open = false;
        self.about_open = false;
        self.close_settings();
        self.compose_open = true;
        self.ensure_spell_checker(cx);
        self.compose_kind = ComposeKind::Draft;
        self.compose_draft = Some((account_id.clone(), msg.id.clone()));
        self.compose_saved = None;
        let from = self.canonical_from(&account_id, &msg.from.email);
        self.begin_compose_sender(from, None);
        self.compose_account_id = account_id;
        self.compose_to.set_text(to_text);
        self.compose_cc.set_text(cc_text);
        self.compose_show_cc = !self.compose_cc.is_empty();
        self.compose_bcc.set_text(bcc_text);
        self.compose_show_bcc = !self.compose_bcc.is_empty();
        self.compose_subject.set_text(subject);
        self.compose_body.set_text(body);
        self.compose_attachments = attachments;
        self.compose_in_reply_to = msg.in_reply_to;
        self.compose_references = msg.references;
        self.mark_compose_baseline();
        self.active_input = if self.compose_to.is_empty() {
            ActiveInput::ComposeTo
        } else {
            ActiveInput::ComposeBody
        };
        cx.notify();
    }

    /// Opens compose as a new forward: no recipients, no reply headers.
    fn open_forward_draft(
        &mut self,
        account_id: String,
        from: String,
        subject: String,
        body: String,
        attachments: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.park_open_compose(cx);
        self.palette_open = false;
        self.add_account_open = false;
        self.about_open = false;
        self.close_settings();
        self.compose_open = true;
        self.ensure_spell_checker(cx);
        self.compose_kind = ComposeKind::Forward;
        self.compose_account_id = account_id;
        self.compose_to.clear();
        self.compose_cc.clear();
        self.compose_bcc.clear();
        self.compose_show_cc = false;
        self.compose_show_bcc = false;
        self.compose_subject.set_text(subject);
        self.begin_compose_sender(from.clone(), Some(body.clone()));
        let body = match self.signature_block(&self.compose_account_id, &from) {
            Some(sig) => format!("\n\n{sig}{body}"),
            None => body,
        };
        self.compose_body.set_text(body);
        self.compose_attachments = attachments;
        self.compose_in_reply_to = None;
        self.compose_references.clear();
        self.mark_compose_baseline();
        self.active_input = ActiveInput::ComposeTo;
        cx.notify();
    }

    /// Forwards a message as an attached `.eml` holding its original source, fetched
    /// from the server: `message_id` (a message row id), or else the newest message of
    /// the open conversation.
    fn open_forward_as_attachment(&mut self, message_id: Option<String>, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_thread_index() else {
            return;
        };
        let thread = &self.store.threads[idx];
        let msg = match &message_id {
            Some(id) => thread.messages.iter().find(|m| m.id == *id),
            None => thread
                .messages
                .iter()
                .rev()
                .find(|m| m.imap_uid.is_some() && m.imap_mailbox.is_some())
                .or(thread.messages.last()),
        };
        let Some(msg) = msg else {
            return;
        };
        if self.demo_mode {
            self.set_status("Forwarding as an attachment needs a connected account");
            cx.notify();
            return;
        }
        let (Some(mailbox), Some(uid)) = (msg.imap_mailbox.clone(), msg.imap_uid) else {
            self.set_error_in(ErrorScope::Reader, "This message is not on the server yet");
            cx.notify();
            return;
        };
        let Some(cfg) = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == thread.account_id)
            .cloned()
        else {
            return;
        };
        let subject = if msg.subject.trim().is_empty() {
            thread.subject.clone()
        } else {
            msg.subject.clone()
        };
        let fwd_subject = if subject.to_ascii_lowercase().starts_with("fwd:") {
            subject.clone()
        } else {
            format!("Fwd: {subject}")
        };
        let file_stem = if subject.trim().is_empty() {
            "message".to_string()
        } else {
            subject.chars().take(80).collect()
        };
        let header_id = msg.message_id.clone();
        let row_id = msg.id.clone();
        let account_id = thread.account_id.clone();
        let from = self.reply_from(&account_id, Some(msg));
        self.set_status("Fetching the original message…");
        cx.notify();

        let job = run_blocking("forward-eml", move || -> Result<PathBuf, String> {
            let secret = oauth::load_session_secret(&cfg).map_err(|e| e.to_string())?;
            let raw =
                imap_smtp::fetch_raw_message(&cfg, &secret, &mailbox, uid, header_id.as_deref())
                    .map_err(|e| format!("{e:#}"))?;
            let dir = links::attachment_cache_dir(&row_id);
            let path = dir.join(links::safe_file_name(&format!("{file_stem}.eml")));
            std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::write(&path, raw))
                .and_then(|()| context_menu::restrict_to_owner(&path))
                .map_err(|e| e.to_string())?;
            Ok(path)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| match result {
                Ok(path) => {
                    let body = String::new();
                    app.open_forward_draft(account_id, from, fwd_subject, body, vec![path], cx);
                    app.set_status("Original message attached");
                }
                Err(err) => {
                    app.set_error_in(ErrorScope::Reader, format!("Could not fetch the message to forward: {err}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Saves a bug-report bundle for a message: `message_id` (a message row id), or
    /// else the newest message of the open conversation. The bundle holds the source,
    /// fetched read-only from the server, and what the cache holds (see
    /// `mail_core::report`). Its folder path goes to the clipboard, ready to paste into
    /// an issue or hand to an agent.
    fn export_bug_report(&mut self, message_id: Option<String>, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_thread_index() else {
            self.set_status("Open a conversation to export one of its messages");
            cx.notify();
            return;
        };
        let thread = &self.store.threads[idx];
        let msg = match &message_id {
            Some(id) => thread.messages.iter().find(|m| m.id == *id),
            None => thread.messages.last(),
        };
        let Some(msg) = msg else {
            return;
        };
        if self.demo_mode {
            self.set_status("Demo messages are not in the mail cache, so they cannot be exported");
            cx.notify();
            return;
        }
        let row_id = msg.id.clone();
        let cfg = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == thread.account_id)
            .cloned();
        let db_path = MailDb::db_path();
        let reports = mail_core::report::reports_dir();
        self.set_status("Exporting the message for a bug report…");
        cx.notify();

        let job = run_blocking(
            "bug-report",
            move || -> Result<(PathBuf, Option<String>), String> {
                use mail_core::report;
                let db = MailDb::open_read_only(&db_path).map_err(|e| format!("{e:#}"))?;
                let stored = db
                    .stored_message(&row_id)
                    .map_err(|e| format!("{e:#}"))?
                    .ok_or("the message is no longer in the mail cache")?;
                let fetched = report::fetch_source(cfg.as_ref(), &stored.summary);
                let source = fetched.as_deref().map_err(String::as_str);
                let dir = report::write_report(&db, &row_id, cfg.as_ref(), source, &reports)
                    .map_err(|e| format!("{e:#}"))?;
                Ok((dir, fetched.err()))
            },
        );
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok((dir, fetch_error)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(dir.display().to_string()));
                        let shown = home_relative(&dir);
                        match fetch_error {
                            None => app.set_status(format!("Bug report saved, path copied: {shown}")),
                            Some(err) => app.set_error_in(ErrorScope::Reader, format!(
                                "Saved the cached copy without the original source ({err}). \
                                 Path copied: {shown}"
                            )),
                        }
                    }
                    Err(err) => app.set_error_in(ErrorScope::Reader, format!("Could not export the message: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_compose_attachments(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files to email".into()),
        });
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok(Some(paths))) => {
                let _ = this.update(cx, |app, cx| {
                    app.attach_paths_to_compose(paths, cx);
                });
            }
            Ok(Err(err)) => {
                let _ = this.update(cx, |app, cx| {
                    app.set_error_in(ErrorScope::Compose, format!("Could not open file picker: {err}"));
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    fn send_compose_with(&mut self, checked: bool, cx: &mut Context<Self>) {
        let to_raw = self.compose_to.as_str().trim().to_string();
        let cc_raw = self.compose_cc.as_str().trim().to_string();
        let bcc_raw = self.compose_bcc.as_str().trim().to_string();
        let subj = if self.compose_subject.as_str().trim().is_empty() {
            "(no subject)".to_string()
        } else {
            self.compose_subject.as_str().trim().to_string()
        };
        let body = self.compose_body.buffer.as_str().trim().to_string();

        self.compose_discard_prompt = false;
        if let Err(err) = validate_compose(
            &to_raw,
            &cc_raw,
            &bcc_raw,
            &body,
            !self.compose_attachments.is_empty(),
        ) {
            match err.field {
                Some(ComposeField::To) => self.active_input = ActiveInput::ComposeTo,
                Some(ComposeField::Cc) => {
                    self.compose_show_cc = true;
                    self.active_input = ActiveInput::ComposeCc;
                }
                Some(ComposeField::Bcc) => {
                    self.compose_show_bcc = true;
                    self.active_input = ActiveInput::ComposeBcc;
                }
                Some(ComposeField::Body) => self.active_input = ActiveInput::ComposeBody,
                None => {}
            }
            self.compose_error = Some(err);
            cx.notify();
            return;
        }
        if let Err(err) = validate_attachment_paths(&self.compose_attachments) {
            self.compose_error = Some(ComposeError {
                field: None,
                message: err,
            });
            cx.notify();
            return;
        }
        self.compose_error = None;
        if !checked && self.ask_before_sending(SendCheckTarget::Compose, &body, cx) {
            return;
        }

        // Kept as a draft until SMTP accepts the message, so nothing is lost if the
        // send fails or the app quits first.
        self.persist_compose_draft(false, cx);
        let account_id = self.compose_account_id.clone();
        // Kept until SMTP accepts the message, so a failure loses nothing.
        let snapshot = self.compose_snapshot();

        if self.demo_mode {
            if let Some(at) = self.outbox.schedule.take() {
                self.schedule_demo_compose(
                    snapshot, &to_raw, &cc_raw, &bcc_raw, &subj, &body, at, cx,
                );
                return;
            }
            let att_metas = imap_smtp::attachment_meta_from_paths(&snapshot.attachments);
            if let Some(thread_id) = self.store.create_sent_thread_with_attachments(
                &account_id,
                &to_raw,
                &subj,
                &body,
                att_metas,
            ) {
                self.stamp_sent_from(&thread_id, &account_id, &snapshot.from);
                if let Some(thread) = snapshot.reply_thread.clone() {
                    self.clear_quick_reply_thread(&thread);
                }
                self.clear_compose();
                if self.folder_selection == FolderSelection::Role(FolderRole::Sent) {
                    self.selected_thread_id = Some(thread_id);
                    self.sync_braille_state(cx);
                }
                let account_label = self
                    .store
                    .account_by_id(&account_id)
                    .map(|a| a.label.clone())
                    .unwrap_or_else(|| "account".to_string());
                self.set_status(format!("Message sent via {account_label} (demo)"));
            }
            cx.notify();
            return;
        }

        let Some(cfg) = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
        else {
            self.compose_error = Some(ComposeError {
                field: None,
                message: format!(
                    "The From account ({account_id}) is not configured. Choose another account."
                ),
            });
            cx.notify();
            return;
        };

        let split_addrs = mail_core::drafts::split_recipients;
        let body_html = snapshot
            .rich_html
            .then(|| email_html(&body));
        let draft = SendDraft {
            account_id: cfg.id.clone(),
            to: split_addrs(&to_raw),
            cc: split_addrs(&cc_raw),
            bcc: split_addrs(&bcc_raw),
            subject: subj,
            body_text: body,
            body_html,
            attachments: snapshot.attachments.clone(),
            references: snapshot.references.clone(),
            in_reply_to: snapshot.in_reply_to.clone(),
            identity: cfg.alias_identity(&snapshot.from),
            calendar: None,
        };

        if let Some(thread) = snapshot.reply_thread.clone() {
            self.clear_quick_reply_thread(&thread);
        }
        self.clear_compose();
        cx.notify();
        self.queue_send(cfg, draft, SendOrigin::Compose(snapshot), cx);
    }

    /// Empties and closes the composer.
    fn clear_compose(&mut self) {
        self.compose_to.clear();
        self.compose_cc.clear();
        self.compose_bcc.clear();
        self.compose_show_cc = false;
        self.compose_show_bcc = false;
        self.compose_subject.clear();
        self.compose_body.set_text("");
        self.compose_attachments.clear();
        self.compose_in_reply_to = None;
        self.compose_references.clear();
        self.compose_baseline = None;
        self.compose_draft = None;
        self.compose_saved = None;
        self.compose_kind = ComposeKind::New;
        self.compose_reply_thread = None;
        self.compose_reply_suffix = None;
        self.compose_reply_opened_rich = false;
        self.begin_compose_sender(String::new(), None);
        self.autosave_generation += 1;
        self.compose_discard_prompt = false;
        self.compose_error = None;
        self.compose_open = false;
        self.active_input = ActiveInput::None;
    }

    /// Reopens the composer with a message whose send failed.
    fn restore_compose(&mut self, snap: ComposeSnapshot) {
        self.palette_open = false;
        self.add_account_open = false;
        self.about_open = false;
        self.close_settings();
        self.compose_account_id = snap.account_id;
        self.compose_to.set_text(snap.to);
        self.compose_cc.set_text(snap.cc);
        self.compose_bcc.set_text(snap.bcc);
        self.compose_show_cc = snap.show_cc;
        self.compose_show_bcc = snap.show_bcc;
        self.compose_subject.set_text(snap.subject);
        self.compose_body.set_text(snap.body);
        self.compose_rich_html = snap.rich_html;
        self.compose_attachments = snap.attachments;
        self.compose_in_reply_to = snap.in_reply_to;
        self.compose_references = snap.references;
        self.compose_baseline = None;
        self.compose_draft = snap.draft;
        self.compose_saved = None;
        self.compose_kind = snap.kind;
        self.compose_reply_thread = snap.reply_thread;
        self.compose_reply_suffix = snap.reply_suffix;
        self.compose_reply_opened_rich = snap.reply_opened_rich;
        self.begin_compose_sender(snap.from, None);
        self.compose_discard_prompt = false;
        self.compose_open = true;
        self.active_input = ActiveInput::ComposeBody;
    }

    /// Completes a send: on success (from the Outbox) records the Sent copy
    /// (locally, and on the server for providers that don't file it themselves);
    /// on failure (a message that could not be built for the Outbox) gives the
    /// text back and says so plainly.
    fn finish_send(
        &mut self,
        cfg: AccountConfig,
        draft: SendDraft,
        origin: SendOrigin,
        result: Result<SentMessage, String>,
        cx: &mut Context<Self>,
    ) {
        let label = cfg.label.clone();
        self.sends_in_flight = self.sends_in_flight.saturating_sub(1);
        let sent = match result {
            Ok(sent) => sent,
            Err(err) => {
                // A refused sign-in reads the same here as in the account banner.
                let problem = account_problem::classify_text(&err, cfg.provider.oauth_only());
                let err = if matches!(
                    problem.kind,
                    account_problem::ProblemKind::Unknown | account_problem::ProblemKind::Unreachable
                ) {
                    err
                } else {
                    self.note_account_error(&cfg.id, &err);
                    format!("{} {}", problem.title(&label), problem.explanation())
                };
                let (scope, noun) = match &origin {
                    SendOrigin::Compose(_) => (ErrorScope::List, "Message"),
                    SendOrigin::QuickReply { .. } => (ErrorScope::Reader, "Reply"),
                };
                let was_compose = matches!(origin, SendOrigin::Compose(_));
                let msg = match self.return_unsent(&cfg, &draft, origin, cx) {
                    Unsent::Composer => {
                        self.compose_error = Some(ComposeError {
                            field: None,
                            message: format!("{label} did not send it: {err}"),
                        });
                        format!(
                            "Message NOT sent via {label}: {err} · your message is back in the composer"
                        )
                    }
                    Unsent::Reply => format!("Reply NOT sent via {label}: {err} · draft restored"),
                    Unsent::Drafts => {
                        let _ = was_compose;
                        format!("{noun} NOT sent via {label}: {err} · saved to Drafts")
                    }
                };
                self.set_error_in(scope, msg);
                cx.notify();
                self.quit_if_idle(cx);
                return;
            }
        };

        // The draft it was written as is done with.
        if let SendOrigin::Compose(snap) = &origin
            && let Some((account, row)) = &snap.draft
        {
            self.remove_draft(account, row, None);
        }

        let thread_key = match &origin {
            SendOrigin::Compose(_) => None,
            SendOrigin::QuickReply { thread_key, .. } => thread_key.clone(),
        };
        let from = draft.sender(&cfg);
        let to: Vec<Address> = draft.to.iter().map(|e| Address::from_email(e.clone())).collect();
        let sent_attachments = if draft.attachments.is_empty() {
            Vec::new()
        } else {
            mail_core::mime::parse_rfc822(
                &sent.raw,
                &cfg.id,
                FolderRole::Sent,
                "",
                0,
                false,
                false,
            )
            .attachments
        };
        let att_metas: Vec<mail_core::Attachment> =
            sent_attachments.iter().map(|a| a.meta.clone()).collect();
        let local_row_id = self.db.as_mut().and_then(|db| {
            db.record_local_sent_with_attachments(
                &cfg.id,
                from,
                to,
                &draft.subject,
                &draft.body_text,
                thread_key.as_deref(),
                Some(&sent.message_id),
                sent_attachments,
            )
            .ok()
        });

        match &origin {
            SendOrigin::Compose(_) => {
                if let Some(thread_id) = self.store.create_sent_thread_with_attachments(
                    &cfg.id,
                    &draft.to.join(", "),
                    &draft.subject,
                    &draft.body_text,
                    att_metas,
                ) {
                    if let Some(identity) = &draft.identity {
                        self.stamp_sent_from(&thread_id, &cfg.id, &identity.email);
                    }
                    if let Some(row_id) = &local_row_id
                        && let Some(thread) =
                            self.store.threads.iter_mut().find(|t| t.id == thread_id)
                        && let Some(msg) = thread.messages.last_mut()
                    {
                        msg.id = row_id.clone();
                    }
                    if self.folder_selection == FolderSelection::Role(FolderRole::Sent) {
                        self.selected_thread_id = Some(thread_id);
                        self.sync_braille_state(cx);
                    }
                }
            }
            SendOrigin::QuickReply { thread_id, .. } => {
                if let Some(row_id) = &local_row_id
                    && let Some(thread) =
                        self.store.threads.iter_mut().find(|t| t.id == *thread_id)
                    && let Some(msg) = thread.messages.last_mut()
                    && msg.imap_uid.is_none()
                {
                    msg.id = row_id.clone();
                }
            }
        }

        if !cfg.server_saves_sent_copy() {
            self.submit_imap(
                &cfg.id,
                ImapCommand::AppendSent {
                    raw: sent.raw,
                    local_row_id,
                },
            );
        }
        self.set_status(format!("Sent via {label}"));
        cx.notify();
        self.quit_if_idle(cx);
    }

    /// Records a message that failed to send as a local draft so its text
    /// and attachments survive. Returns whether that worked.
    fn save_failed_send_as_draft(&mut self, cfg: &AccountConfig, draft: &SendDraft) -> bool {
        let Some(db) = &mut self.db else {
            return false;
        };
        let draft_attachments: Vec<mail_core::ParsedAttachment> = draft
            .attachments
            .iter()
            .filter_map(|p| imap_smtp::read_attachments_from_paths(std::slice::from_ref(p)).ok())
            .flatten()
            .collect();
        let from = draft.sender(cfg);
        let saved = db
            .record_local_draft_content(
                &cfg.id,
                mail_core::drafts::DraftContent::from_send_draft(from, draft, draft_attachments),
            )
            .is_ok();
        if saved && let Ok(threads) = db.load_threads() {
            self.store.threads = threads;
        }
        saved
    }

    fn open_add_account(&mut self, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.about_open = false;
        self.close_settings();
        self.add_account_open = true;
        self.add_editing = None;
        self.add_connecting = false;
        self.add_error = None;
        self.add_oauth_url = None;
        self.add_email.clear();
        self.add_password.clear();
        self.add_display_name.clear();
        self.apply_add_preset(ProviderKind::Imap);
        self.active_input = ActiveInput::AddEmail;
        cx.notify();
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.add_account_open = false;
        self.about_open = false;
        self.settings_open = true;
        self.active_input = ActiveInput::None;
        cx.notify();
    }

    pub(super) fn open_about(&mut self, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.add_account_open = false;
        self.close_settings();
        self.about_open = true;
        self.active_input = ActiveInput::None;
        cx.notify();
    }

    fn apply_add_preset(&mut self, preset: ProviderKind) {
        self.add_preset = preset;
        self.add_error = None;
        self.add_lookup_gen = self.add_lookup_gen.wrapping_add(1);
        self.add_lookup_running = false;
        self.add_looked_up_email = None;
        self.add_lookup_note = None;
        match preset {
            ProviderKind::Imap => {
                self.add_imap_host.clear();
                self.add_smtp_host.clear();
                self.add_imap_port = 993;
                self.add_smtp_port = 465;
            }
            ProviderKind::Gmail => {
                self.add_imap_host.set_text("imap.gmail.com");
                self.add_smtp_host.set_text("smtp.gmail.com");
                self.add_imap_port = 993;
                self.add_smtp_port = 465;
            }
            ProviderKind::Outlook => {
                self.add_imap_host.set_text("outlook.office365.com");
                self.add_smtp_host.set_text("smtp-mail.outlook.com");
                self.add_imap_port = 993;
                self.add_smtp_port = 587;
            }
        }
        if preset.oauth_only() && self.active_input == ActiveInput::AddPassword {
            self.active_input = ActiveInput::AddClientId;
        } else if !preset.oauth_only() && self.active_input == ActiveInput::AddClientId {
            self.active_input = ActiveInput::AddPassword;
        }
    }

    /// Looks the address up once. A second pass through the email field
    /// leaves servers the user has since edited.
    fn maybe_lookup_add_servers(&mut self, cx: &mut Context<Self>) {
        if self.add_preset.oauth_only() || self.add_lookup_running {
            return;
        }
        let email = self.add_email.as_str().trim().to_string();
        if autoconfig::email_domain(&email).is_none() {
            return;
        }
        if self.add_looked_up_email.as_deref() == Some(email.as_str())
            && !self.add_imap_host.as_str().trim().is_empty()
            && !self.add_smtp_host.as_str().trim().is_empty()
        {
            return;
        }
        self.lookup_add_servers(cx);
    }

    fn lookup_add_servers(&mut self, cx: &mut Context<Self>) {
        if self.add_preset.oauth_only() {
            return;
        }
        let email = self.add_email.as_str().trim().to_string();
        if autoconfig::email_domain(&email).is_none() {
            self.add_lookup_note = Some("Enter a full email address to look up its servers.".to_string());
            self.add_lookup_running = false;
            cx.notify();
            return;
        }
        self.add_lookup_gen = self.add_lookup_gen.wrapping_add(1);
        let generation = self.add_lookup_gen;
        self.add_lookup_running = true;
        self.add_lookup_note = Some("Looking up servers…".to_string());
        self.add_error = None;
        cx.notify();

        let looked_up = email.clone();
        let job = run_blocking("autoconfig", move || autoconfig::discover_servers(&email));
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |app, cx| {
                if app.add_lookup_gen != generation {
                    return;
                }
                app.add_lookup_running = false;
                // The field changed while the lookup was in flight. Drop the
                // result so it can't mark the new address as already resolved.
                if app.add_email.as_str().trim() != looked_up {
                    if app.add_lookup_note.as_deref() == Some("Looking up servers…") {
                        app.add_lookup_note = None;
                    }
                    cx.notify();
                    return;
                }
                match res {
                    Ok(Some(found)) => {
                        app.add_imap_host.set_text(found.imap_host.clone());
                        app.add_smtp_host.set_text(found.smtp_host.clone());
                        app.add_imap_port = found.imap_port;
                        app.add_smtp_port = found.smtp_port;
                        app.add_looked_up_email = Some(looked_up);
                        app.add_lookup_note = Some(found.summary());
                    }
                    Ok(None) => {
                        app.add_lookup_note =
                            Some("Enter a full email address to look up its servers.".to_string());
                    }
                    Err(err) => app.add_lookup_note = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The account form's fields in the order Tab visits them.
    fn add_tab_order(&self) -> Vec<ActiveInput> {
        vec![
            ActiveInput::AddEmail,
            if self.add_preset.oauth_only() {
                ActiveInput::AddClientId
            } else {
                ActiveInput::AddPassword
            },
            ActiveInput::AddImapHost,
            ActiveInput::AddSmtpHost,
            ActiveInput::AddDisplayName,
        ]
    }

    /// The composer's visible fields in the order Tab visits them.
    fn compose_tab_order(&self) -> Vec<ActiveInput> {
        let mut order = vec![ActiveInput::ComposeTo];
        if self.compose_show_cc {
            order.push(ActiveInput::ComposeCc);
        }
        if self.compose_show_bcc {
            order.push(ActiveInput::ComposeBcc);
        }
        order.push(ActiveInput::ComposeSubject);
        order.push(ActiveInput::ComposeBody);
        order
    }

    fn next_add_input(&self, current: ActiveInput) -> ActiveInput {
        step_in_order(&self.add_tab_order(), current, true)
    }

    fn submit_add_account(&mut self, cx: &mut Context<Self>) {
        if self.add_connecting {
            return;
        }
        if self.add_editing.is_some() {
            self.submit_edit_account(cx);
            return;
        }

        let email = self.add_email.as_str().trim().to_string();
        let password = self.add_password.as_str().to_string();
        let mut client_id = self.add_client_id.as_str().trim().to_string();
        let imap = split_host_port(self.add_imap_host.as_str(), self.add_imap_port);
        let smtp = split_host_port(self.add_smtp_host.as_str(), self.add_smtp_port);
        let display_name = self.add_display_name.as_str().trim().to_string();
        let oauth = self.add_preset.oauth_only();

        if email.is_empty() || imap.is_none() || smtp.is_none() || (!oauth && password.is_empty()) {
            self.add_error = Some(if oauth {
                "Fill in email, IMAP host, and SMTP host.".to_string()
            } else if self.add_preset == ProviderKind::Imap && (imap.is_none() || smtp.is_none()) {
                "Enter the email address, then look up servers or type the IMAP and SMTP hosts."
                    .to_string()
            } else {
                "Fill in email, password/app-password, IMAP host, and SMTP host.".to_string()
            });
            self.onboard_scroll.set_offset(point(px(0.0), px(0.0)));
            self.add_account_scroll.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
            return;
        }
        let (imap_host, imap_port) = imap.unwrap();
        let (smtp_host, smtp_port) = smtp.unwrap();
        if oauth && client_id.is_empty() {
            client_id = oauth::builtin_client_id(self.add_preset)
                .unwrap_or("")
                .to_string();
        }

        let base_id = email
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect::<String>();
        let mut cfg = match self.add_preset {
            ProviderKind::Imap => AccountConfig::imap_preset(base_id, email.clone()),
            ProviderKind::Gmail => AccountConfig::gmail_preset(base_id, email.clone(), client_id),
            ProviderKind::Outlook => {
                AccountConfig::outlook_preset(base_id, email.clone(), client_id)
            }
        };
        cfg.imap_host = imap_host;
        cfg.imap_port = imap_port;
        cfg.smtp_host = smtp_host;
        cfg.smtp_port = smtp_port;
        cfg.display_name = (!display_name.is_empty()).then_some(display_name);

        let oauth_session = if oauth {
            match oauth::AuthSession::start(&cfg) {
                Ok(session) => Some(session),
                Err(err) => {
                    self.add_error = Some(format!("{err:#}"));
                    self.add_oauth_url = None;
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };

        self.add_connecting = true;
        self.add_error = None;
        self.add_oauth_url = oauth_session.as_ref().map(|session| session.authorize_url.clone());
        if let Some(url) = &self.add_oauth_url {
            if let Err(err) = oauth::open_browser(url) {
                self.add_error = Some(format!(
                    "Could not open a browser ({err}). Use the URL below to sign in."
                ));
            }
            self.set_status(format!(
                "Waiting for {} sign-in in your browser…",
                cfg.provider.display_name()
            ));
        } else {
            self.set_status(format!("Verifying IMAP login for {}…", cfg.email));
        }
        cx.notify();

        let job = run_blocking("account-check", move || {
            if let Some(session) = oauth_session {
                let account_id = cfg.id.clone();
                return match session.finish() {
                    Ok(token) => match imap_smtp::test_account_connection(&cfg, &token) {
                        Ok(()) => {
                            // This id may previously have been a password account.
                            let _ = secrets::delete_password(&account_id);
                            Ok(cfg)
                        }
                        Err(err) => {
                            let _ = oauth::delete_tokens(&account_id);
                            Err(format!("{err:#}"))
                        }
                    },
                    Err(err) => Err(format!("{err:#}")),
                };
            }
            imap_smtp::test_account_connection(&cfg, &password)
                .and_then(|()| secrets::store_password(&cfg.id, &password))
                .map(|()| cfg)
                .map_err(|e| format!("{e:#}"))
        });

        cx.spawn(async move |this, cx| {
            let res = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.add_connecting = false;
                match res {
                    Ok(cfg) => {
                        app.config.accounts.retain(|a| a.id != cfg.id);
                        app.config.accounts.push(cfg.clone());
                        let save_err = app.config.save().err();
                        // A re-added account gets a fresh worker (new settings/password).
                        app.imap_workers.borrow_mut().remove(&cfg.id);
                        app.demo_mode = false;
                        app.show_onboarding = false;
                        app.add_account_open = false;
                        app.add_email.clear();
                        app.add_password.clear();
                        app.add_client_id.clear();
                        app.add_oauth_url = None;
                        app.add_display_name.clear();
                        app.active_input = ActiveInput::None;
                        app.store.accounts = build_accounts_from_config(&app.config);
                        app.compose_account_id = cfg.id.clone();
                        app.active_account = Some(cfg.id);
                        if let Some(db) = &app.db {
                            if let Ok(mbs) = db.load_mailboxes() {
                                app.store.mailboxes = mbs;
                            }
                            if let Ok(threads) = db.load_threads() {
                                app.store.threads = threads;
                            }
                        }
                        app.ensure_valid_selection(cx);
                        app.set_status("Account verified & saved to OS keyring");
                        app.trigger_sync(cx);
                        if let Some(err) = save_err {
                            app.set_error(format!(
                                "Account connected for this session only; settings NOT saved: {err:#}"
                            ));
                        }
                    }
                    Err(err) => {
                        #[cfg(target_os = "android")]
                        log::warn!("Account connection failed: {err}");
                        app.add_oauth_url = None;
                        app.add_error = Some(err);
                        app.onboard_scroll.set_offset(point(px(0.0), px(0.0)));
                        app.add_account_scroll.set_offset(point(px(0.0), px(0.0)));
                        app.set_error("Account verification failed");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_edit_display_name(&mut self, account_id: String, cx: &mut Context<Self>) {
        let current = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .and_then(|a| a.display_name.clone())
            .unwrap_or_default();
        self.settings_name_buffer.set_text(current);
        self.settings_name_edit = Some(account_id);
        self.active_input = ActiveInput::SettingsDisplayName;
        cx.notify();
    }

    fn cancel_edit_display_name(&mut self, cx: &mut Context<Self>) {
        self.settings_name_edit = None;
        self.settings_name_buffer.clear();
        if self.active_input == ActiveInput::SettingsDisplayName {
            self.active_input = ActiveInput::None;
        }
        cx.notify();
    }

    fn save_settings_display_name(&mut self, cx: &mut Context<Self>) {
        let Some(account_id) = self.settings_name_edit.take() else {
            return;
        };
        let name = self.settings_name_buffer.as_str().trim().to_string();
        self.settings_name_buffer.clear();
        if self.active_input == ActiveInput::SettingsDisplayName {
            self.active_input = ActiveInput::None;
        }
        if let Some(acc) = self.config.accounts.iter_mut().find(|a| a.id == account_id) {
            acc.display_name = (!name.is_empty()).then_some(name);
            match self.config.save() {
                Ok(_) => self.set_status("Saved sender name"),
                Err(err) => {
                    self.set_error(format!("Sender name changed for this session only: {err:#}"))
                }
            }
        }
        cx.notify();
    }

    fn begin_edit_signature(&mut self, account_id: String, cx: &mut Context<Self>) {
        let current = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .and_then(|a| a.signature.clone())
            .unwrap_or_default();
        self.signature_buffer.set_text(current);
        self.signature_edit = Some(account_id);
        self.active_input = ActiveInput::SettingsSignature;
        cx.notify();
    }

    fn cancel_edit_signature(&mut self, cx: &mut Context<Self>) {
        self.signature_edit = None;
        self.signature_buffer.clear();
        if self.active_input == ActiveInput::SettingsSignature {
            self.active_input = ActiveInput::None;
        }
        cx.notify();
    }

    fn save_signature(&mut self, cx: &mut Context<Self>) {
        let Some(account_id) = self.signature_edit.take() else {
            return;
        };
        let text = self.signature_buffer.as_str().trim().to_string();
        self.signature_buffer.clear();
        if self.active_input == ActiveInput::SettingsSignature {
            self.active_input = ActiveInput::None;
        }
        if let Some(acc) = self.config.accounts.iter_mut().find(|a| a.id == account_id) {
            acc.signature = (!text.is_empty()).then_some(text);
            match self.config.save() {
                Ok(_) => self.set_status("Saved signature"),
                Err(err) => self.set_error(format!("Signature changed for this session only: {err:#}")),
            }
        }
        cx.notify();
    }

    fn remove_account(&mut self, account_id: &str, cx: &mut Context<Self>) {
        self.config.accounts.retain(|a| a.id != account_id);
        self.inbox_watchers.remove(account_id);
        let _ = self.config.save();
        let _ = secrets::delete_password(account_id);
        let _ = oauth::delete_tokens(account_id);
        if let Some(db) = &mut self.db {
            let _ = db.purge_account_data(account_id);
        }
        if self.active_account.as_deref() == Some(account_id) {
            self.active_account = None;
        }
        if self.config.accounts.is_empty() && !self.demo_mode {
            self.show_onboarding = true;
            self.close_settings();
            self.store = MailStore::new(Vec::new(), Vec::new());
            self.fts_hits = None;
            self.selected_thread_id = None;
            self.active_input = ActiveInput::AddEmail;
        } else if !self.demo_mode {
            self.store.accounts = build_accounts_from_config(&self.config);
            if let Some(db) = &self.db {
                if let Ok(mbs) = db.load_mailboxes() {
                    self.store.mailboxes = mbs;
                }
                if let Ok(threads) = db.load_threads() {
                    self.store.threads = threads;
                }
            }
            self.ensure_valid_selection(cx);
        }
        self.sync_braille_state(cx);
        self.set_status("Removed account");
        cx.notify();
    }

    fn filtered_palette_commands(&self) -> Vec<&'static PaletteCommand> {
        let q = self.palette_query.as_str().trim().to_lowercase();
        PALETTE_COMMANDS
            .iter()
            .filter(|cmd| q.is_empty() || cmd.label.to_lowercase().contains(&q))
            .collect()
    }

    fn execute_palette_action(&mut self, command: Command, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.palette_query.clear();
        self.active_input = ActiveInput::None;
        self.run_command(command, cx);
    }

    fn toggle_palette(&mut self, cx: &mut Context<Self>) {
        self.add_account_open = false;
        self.about_open = false;
        self.close_settings();
        self.palette_open = !self.palette_open;
        self.palette_query.clear();
        self.palette_index = 0;
        self.active_input = if self.palette_open {
            ActiveInput::Palette
        } else {
            ActiveInput::None
        };
        cx.notify();
    }

    fn close_settings(&mut self) {
        self.settings_open = false;
        self.shortcut_recording = None;
    }

    /// Closes whichever dialog is open (palette, compose, add account, settings).
    fn close_dialogs(&mut self, cx: &mut Context<Self>) {
        if self.send_check.take().is_some() || self.outbox.confirm_delete.take().is_some() {
            cx.notify();
            return;
        }
        if self.close_time_picker(cx) {
            return;
        }
        if self.pending_permanent_delete.take().is_some() || self.pending_purge.take().is_some() {
            cx.notify();
            return;
        }
        if self.quit_prompt {
            self.quit_prompt = false;
            cx.notify();
            return;
        }
        if self.image_viewer.is_some() {
            self.close_image_viewer(cx);
            return;
        }
        if self.move_dialog.is_some() {
            self.close_move_dialog();
            cx.notify();
            return;
        }
        if self.folder_dialog.is_some() {
            self.close_folder_dialog(cx);
            return;
        }
        if self.source_view.is_some() {
            self.close_source_view(cx);
            return;
        }
        if self.unsubscribe_dialog.take().is_some() {
            cx.notify();
            return;
        }
        self.palette_open = false;
        self.palette_query.clear();
        self.add_account_open = false;
        self.about_open = false;
        self.close_settings();
        self.active_input = ActiveInput::None;
        cx.notify();
    }

    /// Shows a confirmation or progress message as a toast. It clears itself after a
    /// few seconds. A message that repeats the newest toast replaces it.
    fn set_status(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), None);
    }

    /// A toast with an Undo button for `undo`.
    fn set_status_undo(&mut self, text: impl Into<String>, undo: UndoAction) {
        self.push_toast(text.into(), Some(undo));
    }

    fn push_toast(&mut self, text: String, undo: Option<UndoAction>) {
        // A progress message ("Syncing…") followed by its result is the common case:
        // the result takes its place instead of stacking under it.
        if undo.is_none()
            && let Some(last) = self.toasts.last()
            && last.undo.is_none()
            && (last.text == text || last.text.ends_with('…'))
        {
            self.toasts.pop();
        }
        while self.toasts.len() >= MAX_TOASTS {
            let oldest = self.toasts.remove(0);
            self.finish_undo(oldest.undo);
        }
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast::new(id, text, undo));
    }

    /// Shows a failure as a banner at the top of the pane it belongs to, until it is
    /// dismissed or replaced. With a dialog open it floats above the dialog instead.
    fn set_error(&mut self, text: impl Into<String>) {
        self.set_error_in(ErrorScope::List, text);
    }

    fn set_error_in(&mut self, scope: ErrorScope, text: impl Into<String>) {
        let text = text.into();
        #[cfg(target_os = "android")]
        log::warn!("UI error: {text}");
        let scope = if self.dialog_open() {
            ErrorScope::Dialog
        } else {
            scope
        };
        self.errors.retain(|e| e.scope != scope);
        self.errors.push(PaneError {
            scope,
            text,
            expanded: false,
        });
    }

    fn error_in(&self, scope: ErrorScope) -> Option<&str> {
        self.errors
            .iter()
            .find(|e| e.scope == scope)
            .map(|e| e.text.as_str())
    }

    fn dismiss_error(&mut self, scope: ErrorScope, cx: &mut Context<Self>) {
        self.errors.retain(|e| e.scope != scope);
        cx.notify();
    }

    /// Shows all of a clamped error, or clamps it again: a finger can't hover
    /// for the tooltip that holds the rest.
    fn toggle_error_expanded(&mut self, scope: ErrorScope, cx: &mut Context<Self>) {
        if let Some(error) = self.errors.iter_mut().find(|e| e.scope == scope) {
            error.expanded = !error.expanded;
            cx.notify();
        }
    }

    fn error_expanded(&self, scope: ErrorScope) -> bool {
        self.errors.iter().any(|e| e.scope == scope && e.expanded)
    }

    /// Sends a held server move; a flag change was already sent.
    fn finish_undo(&mut self, undo: Option<UndoAction>) {
        let Some(mut undo) = undo else { return };
        let mut held = Vec::new();
        undo.take_held(&mut held);
        for (account_id, cmd) in held {
            self.submit_imap(&account_id, cmd);
        }
    }

    /// Sends every held server move now (before a sync, so the server agrees with the
    /// cache, and before the window closes). Those toasts lose their Undo.
    fn flush_held_moves(&mut self) {
        let mut cmds = Vec::new();
        for toast in &mut self.toasts {
            if let Some(undo) = &mut toast.undo
                && !matches!(undo, UndoAction::Send { .. })
            {
                undo.take_held(&mut cmds);
                toast.undo = None;
            }
        }
        for (account_id, cmd) in cmds {
            self.submit_imap(&account_id, cmd);
        }
    }

    /// Drops toasts whose time is up, sending any held move with them.
    fn expire_toasts(&mut self) {
        let mut i = 0;
        while i < self.toasts.len() {
            if self.toasts[i].expired() {
                let toast = self.toasts.remove(i);
                self.finish_undo(toast.undo);
            } else {
                i += 1;
            }
        }
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(pos) = self.toasts.iter().position(|t| t.id == id) {
            let toast = self.toasts.remove(pos);
            self.finish_undo(toast.undo);
            cx.notify();
        }
    }

    /// Runs the Undo of toast `id`.
    fn undo_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(pos) = self.toasts.iter().position(|t| t.id == id) else {
            return;
        };
        let toast = self.toasts.remove(pos);
        if let Some(undo) = toast.undo {
            self.run_undo(undo, cx);
        }
        cx.notify();
    }

    /// Reverses one undoable action.
    fn run_undo(&mut self, undo: UndoAction, cx: &mut Context<Self>) {
        match undo {
            UndoAction::Many(all) => {
                for undo in all {
                    self.run_undo(undo, cx);
                }
            }
            UndoAction::Move {
                thread_id,
                rows,
                snapshot,
                ..
            } => {
                if let Some(snapshot) = snapshot {
                    if let Some(slot) = self.store.threads.iter_mut().find(|t| t.id == thread_id) {
                        *slot = *snapshot;
                    }
                    self.select_thread(thread_id, cx);
                    self.set_status("Undone");
                } else if let Some(db) = &self.db
                    && let Err(err) = db.restore_row_states(&rows)
                {
                    self.set_error(format!("Could not undo: {err:#}"));
                } else {
                    self.reload_store_from_db(cx);
                    self.select_thread(thread_id, cx);
                    self.set_status("Undone");
                }
            }
            UndoAction::Flags {
                thread_id,
                unread,
                flagged,
            } => {
                self.store.set_thread_flags(&thread_id, unread, flagged);
                if !self.demo_mode {
                    self.persist_and_push_flags(&thread_id, unread, flagged, cx);
                }
                self.set_status("Undone");
            }
            UndoAction::Send { id } => self.cancel_send(id, cx),
            UndoAction::ReopenCompose(snapshot) => self.reopen_compose(*snapshot, cx),
            UndoAction::ForgetAddress(email) => {
                self.set_address_forgotten(&email, false);
                self.set_status("Undone");
            }
            UndoAction::Snooze(before) => self.restore_snoozes(before, cx),
        }
    }

    /// Starts a timer for every toast that has none, so each disappears (and releases
    /// its held move) without waiting for some other repaint.
    fn schedule_toast_expiry(&mut self, cx: &mut Context<Self>) {
        for toast in &mut self.toasts {
            if toast.scheduled {
                continue;
            }
            toast.scheduled = true;
            let remaining = toast.ttl.saturating_sub(toast.set_at.elapsed());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(remaining).await;
                let _ = this.update(cx, |app, cx| {
                    app.expire_toasts();
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// An error that arrived while a dialog was open, shown above the dialog.
    /// Add account shows its own errors inline instead.
    fn render_dialog_error(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.dialog_open() {
            return None;
        }
        let text = self.error_in(ErrorScope::Dialog)?.to_string();
        if self.add_account_open && self.add_error.is_some() {
            return None;
        }
        let expanded = self.error_expanded(ErrorScope::Dialog);
        Some(
            div()
                .id("dialog-error")
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(24.0))
                .px(px(24.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("dialog-error-card")
                        .occlude()
                        .max_w(px(640.0))
                        .flex_1()
                        .px(px(16.0))
                        .py(px(12.0))
                        .bg(theme.surf)
                        .border_1()
                        .border_color(theme.danger)
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(12.0))
                        // Clamped to three lines; hovering shows all of it, and a
                        // tap unclamps it.
                        .when(!expanded, |d| {
                            d.tooltip(fl_tooltip(text.clone(), None, theme))
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_error_expanded(ErrorScope::Dialog, cx)
                        }))
                        .child(
                            div()
                                .flex_shrink_0()
                                .mt(px(5.0))
                                .w(px(8.0))
                                .h(px(8.0))
                                .bg(theme.danger),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(theme.ink)
                                .text_size(theme.sz(13.0))
                                .line_height(theme.sz(18.0))
                                .when(!expanded, |d| d.line_clamp(3).text_ellipsis())
                                .child(text),
                        )
                        .child(
                            fl_button(
                                "btn-dialog-error-dismiss",
                                "Dismiss",
                                None,
                                ButtonVariant::Ghost,
                                theme,
                            )
                            .h(theme.target(32.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_error(ErrorScope::Dialog, cx)
                            })),
                        ),
                )
                .into_any_element(),
        )
    }

    /// A failure banner for `scope`, to sit at the top of that pane.
    fn render_error_banner(
        &self,
        scope: ErrorScope,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let text = self.error_in(scope)?.to_string();
        let expanded = self.error_expanded(scope);
        let id = format!("error-banner-{scope:?}");
        Some(
            div()
                .id(SharedString::from(id.clone()))
                .w_full()
                .flex_shrink_0()
                .px(px(14.0))
                .py(px(8.0))
                .bg(theme.danger.opacity(0.1))
                .border_b_1()
                .border_color(theme.danger.opacity(0.5))
                .flex()
                .flex_row()
                .items_start()
                .gap(px(10.0))
                // Clamped to three lines; hovering shows all of it, and a tap
                // unclamps it.
                .when(!expanded, |d| {
                    d.tooltip(fl_tooltip(text.clone(), None, theme))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_error_expanded(scope, cx)))
                .child(
                    div()
                        .flex_shrink_0()
                        .mt(px(5.0))
                        .w(px(8.0))
                        .h(px(8.0))
                        .bg(theme.danger),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.ink)
                        .text_size(theme.sz(12.5))
                        .line_height(theme.sz(18.0))
                        .when(!expanded, |d| d.line_clamp(3).text_ellipsis())
                        .child(text),
                )
                .child(
                    fl_icon_button(
                        SharedString::from(format!("btn-{id}-dismiss")),
                        Icon::Close,
                        "Dismiss",
                        None,
                        ButtonVariant::Ghost,
                        None,
                        theme,
                    )
                    .w(theme.target(32.0))
                    .h(theme.target(32.0))
                    .my(px(-6.0))
                    .on_click(cx.listener(move |this, _, _, cx| this.dismiss_error(scope, cx))),
                )
                .into_any_element(),
        )
    }

    /// The stack of toasts near the bottom of the window.
    fn render_toasts(&self, theme: &FilamentTheme, mobile: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.toasts.is_empty() {
            return None;
        }
        let mut stack = div()
            .id("toast-stack")
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(self.toast_bottom(mobile, theme)))
            .px(px(16.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0));
        for toast in &self.toasts {
            let id = toast.id;
            let mut card = div()
                .id(SharedString::from(format!("toast-{id}")))
                .occlude()
                .max_w(px(520.0))
                .pl(px(14.0))
                .pr(px(if toast.undo.is_some() { 6.0 } else { 14.0 }))
                .py(px(if mobile && toast.undo.is_some() { 1.0 } else { 8.0 }))
                .bg(theme.surf2)
                .border_1()
                .border_color(theme.line2)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .min_w_0()
                        .text_color(theme.ink)
                        .text_size(theme.sz(13.0))
                        .line_height(theme.sz(18.0))
                        .line_clamp(2)
                        .text_ellipsis()
                        .child(toast.text.clone()),
                );
            if toast.undo.is_none() {
                card = card
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.dismiss_toast(id, cx)));
            }
            if toast.undo.is_some() {
                card = card.child(
                    fl_button(
                        SharedString::from(format!("btn-toast-undo-{id}")),
                        "Undo",
                        None,
                        ButtonVariant::Ghost,
                        theme,
                    )
                    .h(theme.sp(if mobile { 44.0 } else { 26.0 }))
                    .text_color(theme.sig)
                    .on_click(cx.listener(move |this, _, _, cx| this.undo_toast(id, cx))),
                );
            }
            stack = stack.child(card);
        }
        Some(stack.into_any_element())
    }

    fn dialog_open(&self) -> bool {
        self.palette_open
            || self.add_account_open
            || self.settings_open
            || self.about_open
            || self.pending_permanent_delete.is_some()
            || self.pending_purge.is_some()
            || self.send_check.is_some()
            || self.quit_prompt
            || self.image_viewer.is_some()
            || self.move_dialog.is_some()
            || self.folder_dialog.is_some()
            || self.source_view.is_some()
            || self.unsubscribe_dialog.is_some()
            || self.later.picker.is_some()
            || self.outbox.confirm_delete.is_some()
    }

    fn set_filter(&mut self, mode: FilterMode, cx: &mut Context<Self>) {
        self.filter_mode = mode;
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    fn toggle_prefer_html(&mut self, cx: &mut Context<Self>) {
        self.config.prefer_html = !self.config.prefer_html;
        let _ = self.config.save();
        self.refresh_html_views(cx);
        cx.notify();
    }

    /// Runs what a shortcut or palette entry names.
    fn run_command(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            // While conversations are chosen, these act on all of them.
            Command::NextThread
            | Command::PreviousThread
            | Command::Archive
            | Command::Delete
            | Command::ToggleFlag
            | Command::ToggleUnread
                if self.selection_bar_visible() =>
            {
                self.run_selection_command(command, cx)
            }
            Command::CommandPalette => self.toggle_palette(cx),
            Command::Settings => {
                if self.settings_open {
                    self.close_settings();
                    self.active_input = ActiveInput::None;
                    cx.notify();
                } else {
                    self.open_settings(cx);
                }
            }
            Command::ToggleTheme => self.toggle_theme(cx),
            Command::Close => {
                if self.dialog_open() {
                    self.close_dialogs(cx);
                } else if self.compose_open && self.mobile_layout {
                    self.request_close_compose(cx);
                } else if !self.show_onboarding {
                    self.close_selected_thread(cx);
                }
            }
            Command::NextThread => self.move_selection(1, cx),
            Command::PreviousThread => self.move_selection(-1, cx),
            Command::Reply => {
                if self.selected_thread_id.is_some() {
                    self.focus_quick_reply(cx);
                }
            }
            Command::ReplyAll => self.open_reply_all_compose(cx),
            Command::ExpandReply => self.toggle_reply_composer(cx),
            Command::ChooseFrom => self.open_from_menu(cx),
            Command::Forward => self.open_forward_compose(cx),
            Command::ForwardAsAttachment => self.open_forward_as_attachment(None, cx),
            Command::Compose => self.open_compose(cx),
            Command::Archive => self.act_and_advance(cx, Self::archive_selected),
            Command::Delete => self.act_and_advance(cx, Self::delete_selected),
            Command::ToggleFlag => self.act_and_advance(cx, Self::toggle_flag_selected),
            Command::ToggleUnread => self.toggle_unread_selected(cx),
            Command::FindInMessage => self.open_find(cx),
            Command::Search => {
                self.active_input = ActiveInput::Search;
                cx.notify();
            }
            Command::Sync => self.trigger_sync(cx),
            Command::ToggleHtml => self.toggle_prefer_html(cx),
            Command::ToggleQuotedText => self.toggle_all_quotes(cx),
            Command::AddAccount => self.open_add_account(cx),
            Command::FilterAll => self.set_filter(FilterMode::All, cx),
            Command::FilterUnread => self.set_filter(FilterMode::Unread, cx),
            Command::FilterFlagged => self.set_filter(FilterMode::Flagged, cx),
            Command::ExportBugReport => self.export_bug_report(None, cx),
            Command::Print => self.print_mail(None, None, cx),
            Command::SavePdf => self.save_mail_pdf(None, None, cx),
            Command::ZoomIn => self.adjust_zoom(ZOOM_STEP_PERCENT as i16, cx),
            Command::ZoomOut => self.adjust_zoom(-(ZOOM_STEP_PERCENT as i16), cx),
            Command::ZoomReset => self.set_zoom_percent(DEFAULT_ZOOM_PERCENT, cx),
            Command::ToggleSidebar => self.toggle_sidebar(cx),
            Command::Snooze => self.open_snooze_menu(cx),
            Command::SendLater => self.open_send_later_menu(cx),
            Command::Undo
            | Command::MoveTo
            | Command::ReportSpam
            | Command::ScrollPageDown
            | Command::ScrollPageUp
            | Command::ReadNext
            | Command::ScrollTop
            | Command::ScrollBottom
            | Command::NextMessage
            | Command::PreviousMessage => self.run_keyboard_command(command, cx),
            Command::SelectAll
            | Command::ToggleSelection
            | Command::ExtendSelectionDown
            | Command::ExtendSelectionUp => self.run_selection_command(command, cx),
            Command::Quit => {
                if self.request_quit(cx) {
                    cx.quit();
                }
            }
        }
    }

    /// Keycap text for `command`'s current key, for tooltips and menus.
    fn hint(&self, command: Command) -> Option<SharedString> {
        self.keymap.hint(command)
    }

    /// Replaces `command`'s keys, saves them, and rebuilds the keymap.
    fn set_shortcut_keys(&mut self, command: Command, keys: Vec<KeyBinding>, cx: &mut Context<Self>) {
        shortcuts::store_bindings(&mut self.config, command, &keys);
        self.save_shortcut_config(cx);
    }

    fn save_shortcut_config(&mut self, cx: &mut Context<Self>) {
        self.keymap = Keymap::from_config(&self.config).0;
        if let Err(err) = self.config.save() {
            self.set_error(format!("Shortcut not saved: {err:#}"));
        }
        cx.notify();
    }

    /// Settings → Shortcuts captured `ks` for the command being recorded.
    fn record_shortcut(&mut self, command: Command, ks: &gpui::Keystroke, cx: &mut Context<Self>) {
        if ks.key == "escape" {
            self.shortcut_recording = None;
            cx.notify();
            return;
        }
        // Wait for the real key when only a modifier went down.
        let Some(binding) = KeyBinding::from_keystroke(ks) else {
            return;
        };
        self.shortcut_recording = None;
        let mut moved_from = None;
        if let Some(owner) = self.keymap.owner_of(&binding, command) {
            let rest: Vec<KeyBinding> = self
                .keymap
                .bindings(owner)
                .iter()
                .filter(|b| **b != binding)
                .cloned()
                .collect();
            shortcuts::store_bindings(&mut self.config, owner, &rest);
            moved_from = Some(owner);
        }
        let mut keys = self.keymap.bindings(command).to_vec();
        if !keys.contains(&binding) {
            keys.push(binding.clone());
        }
        let mut message = match moved_from {
            Some(owner) => format!(
                "{} now runs {} (removed from {})",
                binding.display(),
                command.label(),
                owner.label()
            ),
            None => format!("{} now runs {}", binding.display(), command.label()),
        };
        if !self.keymap.is_active(&binding) {
            message.push_str(" · single-key shortcuts are off, so it will not fire until they are on");
        }
        self.set_status(message);
        self.set_shortcut_keys(command, keys, cx);
    }

    fn active_buffer_mut(&mut self) -> Option<&mut TextBuffer> {
        self.buffer_for_mut(self.active_input)
    }

    fn buffer_for(&self, input: ActiveInput) -> Option<&TextBuffer> {
        match input {
            ActiveInput::Search => Some(&self.search_query),
            ActiveInput::QuickReply => Some(&self.quick_reply_draft),
            ActiveInput::Palette => Some(&self.palette_query),
            ActiveInput::ComposeTo => Some(&self.compose_to),
            ActiveInput::ComposeCc => Some(&self.compose_cc),
            ActiveInput::ComposeBcc => Some(&self.compose_bcc),
            ActiveInput::ComposeSubject => Some(&self.compose_subject),
            ActiveInput::ComposeBody => Some(&self.compose_body.buffer),
            ActiveInput::AddDisplayName => Some(&self.add_display_name),
            ActiveInput::AddEmail => Some(&self.add_email),
            ActiveInput::AddPassword => Some(&self.add_password),
            ActiveInput::AddClientId => Some(&self.add_client_id),
            ActiveInput::AddImapHost => Some(&self.add_imap_host),
            ActiveInput::AddSmtpHost => Some(&self.add_smtp_host),
            ActiveInput::SettingsDisplayName => Some(&self.settings_name_buffer),
            ActiveInput::SettingsSignature => Some(&self.signature_buffer),
            ActiveInput::Identity(field) => Some(self.identity_editor.buffer(field)),
            ActiveInput::Find => Some(&self.find_query),
            ActiveInput::FolderName => Some(&self.folder_name),
            ActiveInput::MoveFilter => Some(&self.move_filter),
            ActiveInput::None => None,
        }
    }

    fn buffer_for_mut(&mut self, input: ActiveInput) -> Option<&mut TextBuffer> {
        match input {
            ActiveInput::Search => Some(&mut self.search_query),
            ActiveInput::QuickReply => Some(&mut self.quick_reply_draft),
            ActiveInput::Palette => Some(&mut self.palette_query),
            ActiveInput::ComposeTo => Some(&mut self.compose_to),
            ActiveInput::ComposeCc => Some(&mut self.compose_cc),
            ActiveInput::ComposeBcc => Some(&mut self.compose_bcc),
            ActiveInput::ComposeSubject => Some(&mut self.compose_subject),
            ActiveInput::ComposeBody => Some(&mut self.compose_body.buffer),
            ActiveInput::AddDisplayName => Some(&mut self.add_display_name),
            ActiveInput::AddEmail => Some(&mut self.add_email),
            ActiveInput::AddPassword => Some(&mut self.add_password),
            ActiveInput::AddClientId => Some(&mut self.add_client_id),
            ActiveInput::AddImapHost => Some(&mut self.add_imap_host),
            ActiveInput::AddSmtpHost => Some(&mut self.add_smtp_host),
            ActiveInput::SettingsDisplayName => Some(&mut self.settings_name_buffer),
            ActiveInput::SettingsSignature => Some(&mut self.signature_buffer),
            ActiveInput::Identity(field) => Some(self.identity_editor.buffer_mut(field)),
            ActiveInput::Find => Some(&mut self.find_query),
            ActiveInput::FolderName => Some(&mut self.folder_name),
            ActiveInput::MoveFilter => Some(&mut self.move_filter),
            ActiveInput::None => None,
        }
    }

    /// Follow-up after a text field changed (typing, cursor moves, paste, cut).
    fn after_input_edit(&mut self, input: ActiveInput, cx: &mut Context<Self>) {
        match input {
            ActiveInput::Search => {
                self.schedule_server_search(cx);
                self.refresh_search_fts();
                self.search_edited(cx);
                self.ensure_valid_selection(cx);
            }
            ActiveInput::Palette => self.palette_index = 0,
            ActiveInput::MoveFilter => self.move_index = 0,
            ActiveInput::Find => self.recompute_find(cx),
            ActiveInput::ComposeTo
            | ActiveInput::ComposeCc
            | ActiveInput::ComposeBcc
            | ActiveInput::ComposeSubject
            | ActiveInput::ComposeBody => {
                if input == ActiveInput::ComposeBody {
                    self.compose_body.reanalyze();
                } else if recipients::is_recipient(input) {
                    self.settle_recipient_field(input);
                }
                self.suggest_index = 0;
                self.suggest_hidden = false;
                self.autosave_compose_soon(cx)
            }
            ActiveInput::QuickReply => self.autosave_quick_reply_soon(cx),
            ActiveInput::Identity(_) => self.identity_editor.clear_error(),
            _ => {}
        }
        cx.notify();
    }

    fn editor_mouse_down(
        &mut self,
        input: ActiveInput,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.active_input = input;
        let multiline = input.is_multiline();
        let masked = input.is_masked();
        let index = self
            .buffer_for(input)
            .and_then(|buf| buf.index_for_point(ev.position))
            .unwrap_or(0);

        if ev.button == MouseButton::Middle {
            // Read the primary selection before this click collapses one.
            let pasted = TextBuffer::primary_text(cx);
            let inserted = if let Some(buf) = self.buffer_for_mut(input) {
                buf.place_cursor(index, false);
                if let Some(text) = pasted.as_deref() {
                    buf.paste_text(text, multiline);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            self.text_drag = None;
            if inserted {
                self.after_input_edit(input, cx);
            } else {
                cx.notify();
            }
            return;
        }

        if let Some(buf) = self.buffer_for_mut(input) {
            if ev.click_count >= 3 {
                buf.select_line_at(index);
                self.text_drag = None;
            } else if ev.click_count == 2 {
                buf.select_word_at(index);
                self.text_drag = None;
            } else {
                buf.place_cursor(index, ev.modifiers.shift);
                self.text_drag = Some(input);
            }
        }
        if let Some(buf) = self.buffer_for(input) {
            buf.publish_primary(masked, cx);
        }
        cx.notify();
    }

    fn on_text_drag_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag_pane(ev, cx) {
            return;
        }
        if self.plain_drag.is_some() {
            if ev.pressed_button == Some(MouseButton::Left) {
                self.drag_plain_selection(ev.position, cx);
            } else {
                self.finish_plain_drag();
            }
            return;
        }
        if self.compose_body.is_dragging() {
            if ev.pressed_button == Some(MouseButton::Left) {
                if self.compose_body.drag_to(ev.position, ev.modifiers.control) {
                    cx.notify();
                }
            } else {
                // The button came up where this window could not see it.
                self.end_compose_drag(None, cx);
            }
            return;
        }
        let Some(input) = self.text_drag else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.finish_text_drag(cx);
            return;
        }
        let Some(index) = self
            .buffer_for(input)
            .and_then(|buf| buf.index_for_point(ev.position))
        else {
            return;
        };
        if self
            .buffer_for_mut(input)
            .is_some_and(|buf| buf.extend_to(index))
        {
            cx.notify();
        }
    }

    fn on_text_drag_up(
        &mut self,
        ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.compose_body.is_dragging() {
            self.end_compose_drag(Some(ev.modifiers.control), cx);
        }
        self.finish_pane_drag(cx);
        self.finish_text_drag(cx);
        self.finish_plain_drag();
    }

    fn finish_text_drag(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.text_drag.take() else {
            return;
        };
        let masked = input.is_masked();
        if let Some(buf) = self.buffer_for(input) {
            buf.publish_primary(masked, cx);
        }
    }

    /// Selection drags have to keep tracking after the pointer leaves the field.
    /// A dialog layer occludes the root hitbox, so the root's bubble listener
    /// never runs while the composer is open. Capture does not consult hover.
    fn install_text_drag_listeners(window: &mut Window, app: WeakEntity<Self>) {
        let app_move = app.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let _ = app_move.update(cx, |this, cx| this.on_text_drag_move(ev, window, cx));
        });
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || ev.button != MouseButton::Left {
                return;
            }
            let _ = app.update(cx, |this, cx| this.on_text_drag_up(ev, window, cx));
        });
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // KeyDown does not refresh `window.modifiers`, and a compose sequence can
        // report `Left` instead of `left`. Fold both into the key the field sees.
        let mut ks = event.keystroke.clone();
        let live = window.modifiers();
        ks.modifiers.control |= live.control;
        ks.modifiers.alt |= live.alt;
        ks.modifiers.shift |= live.shift;
        ks.modifiers.platform |= live.platform;
        ks.modifiers.function |= live.function;
        ks.key = canonical_key(&ks.key);
        let ks = &ks;
        let ctrl_or_cmd = ks.modifiers.control || ks.modifiers.platform;
        let key = ks.key.as_str();

        // Settings → Shortcuts is waiting for a key: it takes this one, whatever it is.
        if let Some(command) = self.shortcut_recording {
            if self.settings_open && self.settings_tab == SettingsTab::Shortcuts {
                self.record_shortcut(command, ks, cx);
                cx.stop_propagation();
                return;
            }
            self.shortcut_recording = None;
        }

        // A button tabbed to: Tab moves on, and any other key gives focus back to the
        // window and then does what it always does.
        if filament_ui::fl_route_control_key(&self.focus_handle, ks, window, cx) {
            cx.stop_propagation();
            return;
        }

        // Until the cache is open, only the pane's buttons and window-wide keys work.
        if !self.cache.is_ready() {
            if self.cache_pane_key(ks, window, cx) {
                cx.stop_propagation();
            }
            return;
        }

        // An open context menu is modal and takes every key.
        if self.context_menu.is_some() {
            self.context_menu_key(ks, cx);
            cx.stop_propagation();
            return;
        }

        // Without a text field taking the keys, Tab and Shift+Tab step through the
        // window's buttons (in an open dialog, only its own).
        if self.active_input == ActiveInput::None
            && let Some(forward) = filament_ui::tab_direction(ks)
        {
            filament_ui::fl_focus_step(forward, window);
            cx.stop_propagation();
            return;
        }

        // Escape while dragging text in the composer puts it back.
        if key == "escape" && self.compose_body.cancel_text_drag() {
            self.compose_drag_ticker = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Send's "meant to attach a file?" question takes every key.
        if self.send_check.is_some() {
            self.send_check_key(key, ctrl_or_cmd, cx);
            cx.stop_propagation();
            return;
        }

        // So do Send later's and Snooze's time picker, and "Delete this message?".
        if self.time_picker_key(ks, cx) || self.outbox_delete_key(key, cx) {
            cx.stop_propagation();
            return;
        }

        // "Delete permanently?" takes every key: Enter deletes, Esc keeps it.
        if self.pending_permanent_delete.is_some() {
            match key {
                "enter" => self.confirm_permanent_delete(cx),
                "escape" => self.close_dialogs(cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }

        // "Unsubscribe from …?" takes every key: Enter unsubscribes, Esc keeps it.
        if self.unsubscribe_dialog.is_some() {
            match key {
                "enter" => self.confirm_unsubscribe(cx),
                "escape" => self.close_dialogs(cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }

        // "Permanently delete N conversations?" the same.
        if self.pending_purge.is_some() {
            match key {
                "enter" => self.confirm_purge(cx),
                "escape" => self.close_dialogs(cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }

        // "Quit without saving?" takes every key; Esc keeps working.
        if self.quit_prompt {
            if key == "escape" {
                self.close_dialogs(cx);
            }
            cx.stop_propagation();
            return;
        }

        // The picture viewer takes every key: arrows, zoom, Esc.
        if self.image_viewer.is_some() {
            self.image_viewer_key(ks, cx);
            cx.stop_propagation();
            return;
        }

        // The composer's "Discard this message?" prompt: Enter discards, Esc goes back
        // to the message, and so does any other key, which then edits as usual.
        if self.compose_open && self.compose_discard_prompt {
            match key {
                "enter" if !ctrl_or_cmd => {
                    self.discard_compose(cx);
                    cx.stop_propagation();
                    return;
                }
                "escape" => {
                    self.compose_discard_prompt = false;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                _ => {
                    self.compose_discard_prompt = false;
                    cx.notify();
                }
            }
        }
        // A field error goes away once the person edits; sending checks again.
        if self.compose_open
            && key != "tab"
            && !(ctrl_or_cmd && key == "enter")
            && self.compose_error.as_ref().is_some_and(|e| e.field.is_some())
        {
            self.compose_error = None;
            cx.notify();
        }

        // Pasting an image attaches it.
        if self.try_paste_image(ks, cx) {
            cx.stop_propagation();
            return;
        }

        // Formatting and spelling keys in the message win over app shortcuts (Ctrl+B
        // is bold there, not the sidebar).
        if self.compose_open
            && self.active_input == ActiveInput::ComposeBody
            && self.compose_body_shortcut(ks, cx)
        {
            cx.stop_propagation();
            return;
        }

        // Shortcuts that work anywhere, over dialogs too. Single keys among them are
        // skipped while a text field has focus.
        let typing = self.active_input != ActiveInput::None;
        if let Some(command) = self.keymap.lookup(ks, Scope::Global, typing) {
            let blocked = self.show_onboarding
                && matches!(command, Command::CommandPalette | Command::Settings);
            if !blocked {
                self.run_command(command, cx);
                return;
            }
        }
        if ctrl_or_cmd
            && key == "c"
            && self.active_input == ActiveInput::None
            && !self.dialog_open()
            && !self.compose_open
            && !self.show_onboarding
        {
            let html_sel = self
                .html_views
                .values()
                .filter_map(|view| view.read(cx).selected_text())
                .find(|sel| !sel.is_empty());
            if let Some(sel) = html_sel {
                cx.write_to_clipboard(ClipboardItem::new_string(sel));
                self.set_status("Copied selection");
                cx.notify();
                return;
            }
            let plain_sel = self
                .plain_views
                .values()
                .find_map(|views| self.plain_selection_text(views, cx));
            if let Some(text) = plain_sel {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.set_status("Copied selection");
                cx.notify();
                return;
            }
        }

        // The search box's suggestions take Up, Down, Enter, Tab and Esc while shown.
        if self.handle_search_suggestion_key(key, ks, cx) {
            return;
        }
        // So do the recipient suggestions, and a recipient field its chips' keys,
        // before Esc closes the composer.
        if self.compose_open
            && (self.handle_suggestion_key(key, ks, cx) || self.recipient_key(ks, cx))
        {
            return;
        }

        // Escape always unwinds overlays / active inputs / selection
        if key == "escape" {
            if self.mobile_drawer_open {
                self.set_mobile_drawer(false, cx);
                cx.stop_propagation();
                return;
            } else if self.dialog_open() {
                self.close_dialogs(cx);
                cx.stop_propagation();
                return;
            } else if self.find_open {
                self.close_find(cx);
                cx.stop_propagation();
                return;
            } else if self.compose_open && (self.active_input.is_compose() || self.mobile_layout) {
                self.request_close_compose(cx);
                cx.stop_propagation();
                return;
            } else if self.selection_bar_visible() && self.active_input == ActiveInput::None {
                self.clear_multi(cx);
                cx.stop_propagation();
                return;
            } else if self.mobile_search_open {
                self.mobile_search_open = false;
                self.clear_search(cx);
                cx.stop_propagation();
                return;
            } else if self.active_input != ActiveInput::None && !self.show_onboarding {
                self.active_input = ActiveInput::None;
                cx.stop_propagation();
                cx.notify();
                return;
            } else if !self.show_onboarding && self.selected_thread_id.is_some() {
                self.close_selected_thread(cx);
                cx.stop_propagation();
                return;
            }
            // Nothing to unwind: let Android Back minimize the activity cleanly.
            return;
        }

        // Route to active text input
        if self.active_input != ActiveInput::None {
            if self.palette_open && self.active_input == ActiveInput::Palette {
                let cmds = self.filtered_palette_commands();
                match key {
                    "down" => {
                        if !cmds.is_empty() {
                            self.palette_index = (self.palette_index + 1).min(cmds.len() - 1);
                        }
                        cx.notify();
                        return;
                    }
                    "up" => {
                        self.palette_index = self.palette_index.saturating_sub(1);
                        cx.notify();
                        return;
                    }
                    "enter" => {
                        if let Some(cmd) = cmds.get(self.palette_index) {
                            let command = cmd.command;
                            self.execute_palette_action(command, cx);
                        }
                        return;
                    }
                    _ => {}
                }
            }

            if self.move_dialog.is_some()
                && self.active_input == ActiveInput::MoveFilter
                && self.move_dialog_key(key, cx)
            {
                return;
            }

            // Tab moves between the composer's fields, except on a list in the
            // message, where it indents (Shift+Tab outdents).
            if key == "tab"
                && self.compose_open
                && !(self.active_input == ActiveInput::ComposeBody && self.compose_body.tab_indents())
            {
                // Shift+Tab goes back a field.
                let order = self.compose_tab_order();
                self.active_input = step_in_order(&order, self.active_input, !ks.modifiers.shift);
                cx.notify();
                return;
            }

            if key == "tab" && self.identity_tab(ks.modifiers.shift, cx) {
                return;
            }

            if key == "tab" && (self.add_account_open || self.show_onboarding) {
                let leaving_email = self.active_input == ActiveInput::AddEmail;
                let order = self.add_tab_order();
                self.active_input = step_in_order(&order, self.active_input, !ks.modifiers.shift);
                if leaving_email && !ks.modifiers.shift {
                    self.maybe_lookup_add_servers(cx);
                }
                cx.notify();
                return;
            }

            let active = self.active_input;
            let multiline = active.is_multiline();
            let masked = active.is_masked();

            let outcome = if active == ActiveInput::ComposeBody {
                self.compose_body.handle_key(ks, cx)
            } else if let Some(buf) = self.active_buffer_mut() {
                buf.handle_keystroke(ks, multiline, masked, cx)
            } else {
                InputKeyOutcome::Ignored
            };

            match outcome {
                InputKeyOutcome::Consumed => {
                    cx.stop_propagation();
                    self.after_input_edit(active, cx);
                    if let Some(buf) = self.buffer_for(active) {
                        buf.publish_primary(masked, cx);
                    }
                }
                InputKeyOutcome::Submit => match active {
                    ActiveInput::Search => {
                        self.active_input = ActiveInput::None;
                        self.search_generation += 1;
                        self.search_waiting = None;
                        self.start_server_search(false, cx);
                        self.refresh_search_fts();
                        self.remember_search();
                        self.ensure_valid_selection(cx);
                        cx.notify();
                    }
                    ActiveInput::QuickReply => self.send_quick_reply(cx),
                    ActiveInput::ComposeTo
                    | ActiveInput::ComposeCc
                    | ActiveInput::ComposeBcc
                    | ActiveInput::ComposeSubject => {
                        if ctrl_or_cmd {
                            self.send_compose(cx);
                        } else {
                            self.active_input = match active {
                                ActiveInput::ComposeTo => ActiveInput::ComposeSubject,
                                ActiveInput::ComposeSubject => ActiveInput::ComposeBody,
                                _ => ActiveInput::ComposeSubject,
                            };
                            cx.notify();
                        }
                    }
                    ActiveInput::ComposeBody => self.send_compose(cx),
                    ActiveInput::AddEmail => {
                        if ctrl_or_cmd {
                            self.submit_add_account(cx);
                        } else {
                            self.active_input = self.next_add_input(ActiveInput::AddEmail);
                            self.maybe_lookup_add_servers(cx);
                            cx.notify();
                        }
                    }
                    ActiveInput::AddPassword
                    | ActiveInput::AddClientId
                    | ActiveInput::AddSmtpHost => {
                        self.submit_add_account(cx);
                    }
                    ActiveInput::AddImapHost => {
                        if ctrl_or_cmd {
                            self.submit_add_account(cx);
                        } else {
                            self.active_input = ActiveInput::AddSmtpHost;
                            cx.notify();
                        }
                    }
                    ActiveInput::AddDisplayName => {
                        if ctrl_or_cmd {
                            self.submit_add_account(cx);
                        } else {
                            self.active_input = ActiveInput::AddEmail;
                            cx.notify();
                        }
                    }
                    ActiveInput::SettingsDisplayName => self.save_settings_display_name(cx),
                    ActiveInput::SettingsSignature => self.save_signature(cx),
                    ActiveInput::Identity(_) => self.save_identity_edit(cx),
                    ActiveInput::Find => self.find_step(if ks.modifiers.shift { -1 } else { 1 }, cx),
                    ActiveInput::FolderName => self.submit_folder_dialog(cx),
                    ActiveInput::Palette | ActiveInput::MoveFilter | ActiveInput::None => {}
                },
                InputKeyOutcome::Ignored => {}
            }
            return;
        }

        // Everything below acts on the mail list, which dialogs cover; the composer covers the reader.
        if self.show_onboarding || self.dialog_open() || self.compose_open {
            return;
        }
        if let Some(command) = self.keymap.lookup(ks, Scope::List, false) {
            // A command may focus a text field (Reply, Forward); its key must not then
            // be typed into it as well.
            cx.stop_propagation();
            self.run_command(command, cx);
        }
    }

    /// Minimize, maximize and close. `phone_width` is the window's width when they
    /// sit in the phone top bar, where they are touch-sized and, in a very narrow
    /// window, only Close is left.
    fn render_window_controls(
        &self,
        theme: &FilamentTheme,
        is_maximized: bool,
        phone_width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let touch_w = mobile::MOBILE_WINDOW_CONTROL_WIDTH;
        let (button_w, close_w) = match phone_width {
            Some(_) => (touch_w, touch_w),
            None => (38.0, 40.0),
        };
        let all_controls =
            phone_width.is_none_or(|w| w >= mobile::MOBILE_ALL_WINDOW_CONTROLS_WIDTH);
        let hover_bg = theme.hover;
        let pressed_bg = theme.pressed;
        // The close button turns the usual window-manager red, in both themes.
        let close_hover_bg = rgb(CLOSE_HOVER_BG);
        let close_pressed_bg = rgb(CLOSE_PRESSED_BG);
        let line_col = theme.ink;
        let close_hover_fg: gpui::Hsla = rgb(0xffffff).into();

        let min_btn = div()
            .id("win-min")
            .w(px(button_w))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.bg(pressed_bg))
            .on_click(|_, window, _| window.minimize_window())
            .child(div().w(px(10.0)).h(px(1.0)).bg(line_col));

        let max_icon = fl_window_maximize_glyph(is_maximized, line_col);

        let max_btn = div()
            .id("win-max")
            .w(px(button_w))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.bg(pressed_bg))
            .on_click(|_, window, _| window.zoom_window())
            .child(max_icon);

        let close_btn = div()
            .id("win-close")
            .w(px(close_w))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(close_hover_bg))
            .active(move |s| s.bg(close_pressed_bg))
            .on_click(cx.listener(|this, _, window, cx| {
                let quitting = !crate::desktop::keeps_running(cx);
                if quitting && !this.request_quit(cx) {
                    return;
                }
                this.flush_held_moves();
                this.save_window_state_now(window);
                this.window_focused = false;
                window.remove_window();
                if quitting {
                    cx.quit();
                }
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        // Centred on a whole device pixel, the 1px strokes run
                        // through pixel centres and stay sharp at any text size.
                        let scale = window.scale_factor();
                        let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
                        let cx_pt = snap(bounds.origin.x + bounds.size.width * 0.5);
                        let cy_pt = snap(bounds.origin.y + bounds.size.height * 0.5);
                        let r = px(4.5);
                        let stroke_col = if bounds.contains(&window.mouse_position()) {
                            close_hover_fg
                        } else {
                            line_col
                        };

                        let mut b1 = PathBuilder::stroke(px(1.0));
                        b1.move_to(point(cx_pt - r, cy_pt - r));
                        b1.line_to(point(cx_pt + r, cy_pt + r));
                        if let Ok(p1) = b1.build() {
                            window.paint_path(p1, stroke_col);
                        }

                        let mut b2 = PathBuilder::stroke(px(1.0));
                        b2.move_to(point(cx_pt + r, cy_pt - r));
                        b2.line_to(point(cx_pt - r, cy_pt + r));
                        if let Ok(p2) = b2.build() {
                            window.paint_path(p2, stroke_col);
                        }
                    },
                )
                .w_full()
                .h_full(),
            );

        div()
            .h_full()
            .ml(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .when(all_controls, |d| d.child(min_btn).child(max_btn))
            .child(close_btn)
    }

    fn render_top_bar(
        &self,
        theme: &FilamentTheme,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_csd = matches!(window.window_decorations(), Decorations::Client { .. });
        let is_maximized = window.is_maximized();

        let folder_label = match &self.folder_selection {
            FolderSelection::Role(r) => r.display_name().to_string(),
            FolderSelection::Custom { mailbox_name, .. } => mailbox_name.clone(),
        };

        let scope_label = match &self.active_account {
            Some(acc_id) => self
                .store
                .account_by_id(acc_id)
                .map(|a| format!("{} / {folder_label}", a.label))
                .unwrap_or(folder_label),
            None => format!("Unified / {folder_label}"),
        };

        // The spinner is its own fixed box in the Braille font so the label never shifts
        // vertically, and the button keeps one width for "Sync" and "Syncing".
        let sync_leading = if self.is_syncing {
            fl_spinner(self.spinner_frame, BUTTON_LINE_HEIGHT, theme).into_any_element()
        } else {
            fl_icon(Icon::Sync, ICON_SIZE, theme.mute)
        };
        let sync_tip = if self.is_syncing {
            "Syncing mail…".to_string()
        } else {
            format!("Sync mail · {}", last_synced_label(self.last_synced))
        };
        let sync_button = fl_square_button("btn-sync", sync_leading, ButtonVariant::Ghost, theme)
            .tooltip(fl_tooltip(sync_tip, self.hint(Command::Sync), theme))
            .on_click(cx.listener(|this, _, _, cx| this.trigger_sync(cx)));

        let mut right_cluster = div()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(px(8.0))
            .when(!is_csd, |d| d.pr(px(12.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        if !self.minimal_top_bar() {
            let app_menu_open = self
                .context_menu
                .as_ref()
                .is_some_and(|m| *m.target() == ContextTarget::AppMenu);
            let menu_bounds_cell = self.app_menu_bounds.clone();
            let mut menu_btn = fl_icon_button_untipped(
                "btn-app-menu",
                Icon::Menu,
                ButtonVariant::Ghost,
                None,
                theme,
            );
            if app_menu_open {
                menu_btn = menu_btn.bg(theme.selected);
            }
            // While the folder rail (and its Compose button) is off screen, Compose
            // is here.
            let rail_hidden =
                self.layout_class != LayoutClass::Wide || self.pane_state.rail_collapsed;
            right_cluster = right_cluster
                .when(rail_hidden, |d| {
                    d.child(
                        if compact {
                            fl_icon_button_untipped(
                                "btn-compose-bar",
                                Icon::Compose,
                                ButtonVariant::Signal,
                                None,
                                theme,
                            )
                        } else {
                            fl_button_with_icon(
                                "btn-compose-bar",
                                Icon::Compose,
                                "Compose",
                                None,
                                ButtonVariant::Signal,
                                theme,
                            )
                        }
                        .tooltip(fl_tooltip(
                            "Compose new message",
                            self.hint(Command::Compose),
                            theme,
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.open_compose(cx))),
                    )
                })
                .child(sync_button)
                .child(
                    if compact {
                        fl_icon_button_untipped(
                            "btn-settings",
                            Icon::Settings,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                    } else {
                        fl_button_with_icon(
                            "btn-settings",
                            Icon::Settings,
                            "Settings",
                            None,
                            ButtonVariant::Ghost,
                            theme,
                        )
                    }
                    .tooltip(fl_tooltip("Settings", self.hint(Command::Settings), theme))
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
                )
                .child(
                    menu_btn
                        .when(!app_menu_open, |b| b.tooltip(fl_tooltip("Menu", None, theme)))
                        .relative()
                        .child(
                            canvas(
                                move |bounds, _, _| menu_bounds_cell.set(Some(bounds)),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                            let pos = match this.app_menu_bounds.get() {
                                Some(b) => point(b.right(), b.bottom() + px(4.0)),
                                None => ev.position(),
                            };
                            this.open_context_menu(pos, ContextTarget::AppMenu, cx);
                        })),
                );
        } else {
            let toggle_icon = match theme.mode.toggle() {
                ThemeMode::Light => Icon::Sun,
                ThemeMode::Dark => Icon::Moon,
            };
            right_cluster = right_cluster.child(
                fl_button_with_icon(
                    "btn-theme-onboard",
                    toggle_icon,
                    theme.mode.toggle().label(),
                    None,
                    ButtonVariant::Ghost,
                    theme,
                )
                .tooltip(fl_tooltip("Toggle theme", self.hint(Command::ToggleTheme), theme))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx))),
            );
        }

        if is_csd {
            // A dialog's layer draws these over its scrim; hidden here, they don't
            // show a second time beneath it.
            right_cluster = right_cluster.child(
                div()
                    .h_full()
                    .flex()
                    .when(self.dialog_open(), |d| d.invisible())
                    .child(self.render_window_controls(theme, is_maximized, None, cx)),
            );
        }

        // Without room for the rail beside the list, this button opens it as a drawer.
        let sidebar_hidden = if self.layout_class == LayoutClass::Wide {
            self.pane_state.rail_collapsed
        } else {
            !self.mobile_drawer_open
        };
        let mut left_cluster = div()
            .pl(px(12.0))
            .pr(px(12.0))
            // Room for the sidebar button's focus ring, which `overflow_hidden` would clip.
            .py(px(4.0))
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .when(!self.minimal_top_bar(), |d| {
                d.child(
                    fl_icon_button(
                        "btn-sidebar",
                        Icon::Sidebar,
                        if sidebar_hidden { "Show folders" } else { "Hide folders" },
                        self.hint(Command::ToggleSidebar),
                        ButtonVariant::Ghost,
                        Some(if sidebar_hidden { theme.mute } else { theme.ink }),
                        theme,
                    )
                    .flex_shrink_0()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(theme.ink)
                    .text_size(theme.sz(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Filament Mail"),
            );

        if !self.minimal_top_bar() {
            left_cluster = left_cluster
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(theme.mute)
                        .text_size(theme.sz(13.0))
                        .child(scope_label),
                );
        }

        div()
            .id("filament-titlebar")
            .h(theme.sp(TITLEBAR_HEIGHT))
            .w_full()
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .when(is_csd, |bar| {
                // Touch drags on a window-drag area move the window.
                bar.window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |e, window, cx| {
                        cx.stop_propagation();
                        if e.click_count >= 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    })
                    .on_mouse_down(MouseButton::Right, |e, window, cx| {
                        cx.stop_propagation();
                        window.show_window_menu(e.position);
                    })
            })
            .child(left_cluster)
            .child(right_cluster)
    }

    /// Settings → Shortcuts: the single-key switch and every command's keys, which
    /// can be removed, added by pressing them, or reset.
    fn render_shortcut_settings(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let single_on = self.keymap.single_key_enabled();
        let mut col = div().flex().flex_col();

        col = col.child(
            div()
                .pb(px(14.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_color(theme.ink)
                                .text_size(theme.sz(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .child("Single-key shortcuts"),
                        )
                        .child(div().text_color(theme.mute).text_size(theme.sz(12.0)).child(
                            "Allow letter, number, and symbol keys (when bound below) to act on the \
                             mail list. Ctrl and Alt shortcuts, function keys, arrows, Page Up/Down, Home, End, \
                             and Delete always work.",
                        )),
                )
                .child(
                    fl_button(
                        "set-single-key",
                        if single_on { "On" } else { "Off" },
                        None,
                        if single_on {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        },
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.config.single_key_shortcuts = !this.config.single_key_shortcuts;
                        this.save_shortcut_config(cx);
                    })),
                ),
        );

        for (scope, heading) in [
            (Scope::Global, "Anywhere"),
            (Scope::List, "Mail list (no dialog open, not typing)"),
        ] {
            col = col.child(
                div()
                    .pt(px(16.0))
                    .pb(px(4.0))
                    .text_color(theme.mute)
                    .text_size(theme.text(filament_ui::TextStep::Value))
                    .font_weight(FontWeight::MEDIUM)
                    .child(heading),
            );
            for command in Command::ALL.into_iter().filter(|c| c.scope() == scope) {
                col = col.child(self.render_shortcut_row(command, theme, cx));
            }
        }

        let all_default = self.keymap.all_default();
        col = col.child(
            div()
                .pt(px(16.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.mute)
                        .text_size(theme.text(filament_ui::TextStep::Value))
                        .child("Changes are saved under [shortcuts] in config.toml."),
                )
                .child(
                    fl_button(
                        "set-shortcuts-reset-all",
                        "Reset all",
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .fl_disabled(all_default)
                    .when(!all_default, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.config.shortcuts.clear();
                            this.shortcut_recording = None;
                            this.set_status("Shortcuts reset to defaults");
                            this.save_shortcut_config(cx);
                        }))
                    }),
                ),
        );
        col.into_any_element()
    }

    fn render_shortcut_row(
        &self,
        command: Command,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = command.id();
        let bindings = self.keymap.bindings(command);
        let recording = self.shortcut_recording == Some(command);
        let mut keys = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(6.0));

        if bindings.is_empty() && !recording {
            keys = keys.child(div().text_color(theme.mute).text_size(theme.sz(12.0)).child("None"));
        }
        for (ix, binding) in bindings.iter().enumerate() {
            let active = self.keymap.is_active(binding);
            let remaining: Vec<KeyBinding> = bindings
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != ix)
                .map(|(_, b)| b.clone())
                .collect();
            let remove_label = format!("Remove {}", binding.display());
            keys = keys.child(
                div()
                    .h(theme.target(24.0))
                    .pl(px(7.0))
                    .pr(px(2.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .bg(theme.bg)
                    .border_1()
                    .border_color(theme.line)
                    .text_size(theme.sz(12.0))
                    .text_color(if active { theme.ink } else { theme.mute })
                    .child(binding.display())
                    .child(
                        div()
                            .id(SharedString::from(format!("sc-rm-{id}-{ix}")))
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .active(|s| s.bg(theme.pressed))
                            .tooltip(fl_tooltip(remove_label, None, theme))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.shortcut_recording = None;
                                this.set_shortcut_keys(command, remaining.clone(), cx);
                            }))
                            .child(fl_icon(Icon::Close, 10.0, theme.mute)),
                    ),
            );
        }

        if recording {
            keys = keys.child(
                div()
                    .id(SharedString::from(format!("sc-rec-{id}")))
                    .h(theme.target(24.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .border_1()
                    .border_color(theme.sig)
                    .text_color(theme.sig)
                    .text_size(theme.sz(12.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shortcut_recording = None;
                        cx.notify();
                    }))
                    .child("Press a key… (Esc cancels)"),
            );
        } else {
            keys = keys.child(
                fl_button(
                    SharedString::from(format!("sc-add-{id}")),
                    "Add",
                    None,
                    ButtonVariant::Ghost,
                    theme,
                )
                .h(theme.target(24.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shortcut_recording = Some(command);
                    this.active_input = ActiveInput::None;
                    cx.notify();
                })),
            );
        }
        if !self.keymap.is_default(command) {
            let defaults: Vec<KeyBinding> = command
                .default_bindings()
                .iter()
                .filter_map(|k| KeyBinding::parse(k))
                .collect();
            keys = keys.child(
                fl_button(
                    SharedString::from(format!("sc-reset-{id}")),
                    "Reset",
                    None,
                    ButtonVariant::Ghost,
                    theme,
                )
                .h(theme.target(24.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shortcut_recording = None;
                    this.set_shortcut_keys(command, defaults.clone(), cx);
                })),
            );
        }

        div()
            .py(px(7.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.ink)
                    .text_size(theme.sz(13.0))
                    .child(command.label()),
            )
            .child(div().flex_1().min_w_0().child(keys))
    }

    /// The full-window layer a dialog sits on. It dims the app and occludes it, so
    /// pointer hover, clicks and scrolling never reach the list or reader underneath;
    /// a click outside the dialog closes it. With client-side decorations the
    /// title-bar strip still moves the window and the window buttons still work.
    fn render_dialog_layer(
        &self,
        id: &'static str,
        top_aligned: bool,
        card: AnyElement,
        theme: &FilamentTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let insets = SafeInsets::current();
        let top_pad = if top_aligned {
            px(96.0 + insets.top)
        } else {
            let usable_h = (window.viewport_size().height
                - px(insets.top + insets.effective_bottom()))
            .max(px(200.0));
            px(insets.top) + dialog_top(usable_h)
        };
        let mut layer = div()
            .id(SharedString::from(format!("{id}-overlay")))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .justify_center()
            .items_start()
            .pt(top_pad)
            .child(
                div()
                    .id(SharedString::from(format!("{id}-backdrop")))
                    .absolute()
                    .inset_0()
                    .bg(theme.scrim)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.close_dialogs(cx)),
                    ),
            );

        if matches!(window.window_decorations(), Decorations::Client { .. }) {
            // Over the phone top bar, the strip and its controls match that bar's.
            let phone_width = self
                .mobile_layout
                .then(|| f32::from(window.viewport_size().width));
            layer = layer.child(
                div()
                    .id(SharedString::from(format!("{id}-titlebar")))
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    // As tall as the bar beneath (which scales with text size), so
                    // these buttons sit exactly over its own and don't show twice.
                    .h(if phone_width.is_some() {
                        px(MOBILE_TOP_BAR_HEIGHT)
                    } else {
                        theme.sp(TITLEBAR_HEIGHT)
                    })
                    .flex()
                    .flex_row()
                    .justify_end()
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |e, window, cx| {
                        cx.stop_propagation();
                        if e.click_count >= 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    })
                    .on_mouse_down(MouseButton::Right, |e, window, cx| {
                        cx.stop_propagation();
                        window.show_window_menu(e.position);
                    })
                    .child(
                        div()
                            .h_full()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(self.render_window_controls(
                                theme,
                                window.is_maximized(),
                                phone_width,
                                cx,
                            )),
                    ),
            );
        }

        layer
            .child(
                div()
                    .id(SharedString::from(format!("{id}-card-wrap")))
                    .relative()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(card),
            )
            .into_any_element()
    }

    /// The server mailboxes behind a folder selection, as (account, mailbox, role),
    /// limited to the active account. Flagged is virtual and has none.
    fn mailboxes_for_selection(&self, selection: &FolderSelection) -> Vec<(String, String, FolderRole)> {
        match selection {
            FolderSelection::Custom {
                account_id,
                mailbox_name,
            } => vec![(account_id.clone(), mailbox_name.clone(), FolderRole::Custom)],
            FolderSelection::Role(FolderRole::Flagged) => Vec::new(),
            FolderSelection::Role(role) => self
                .store
                .mailboxes
                .iter()
                .filter(|mb| mb.role == Some(*role))
                .filter(|mb| {
                    self.active_account
                        .as_deref()
                        .is_none_or(|a| a == mb.account_id)
                })
                .map(|mb| (mb.account_id.clone(), mb.name.clone(), *role))
                .collect(),
        }
    }

    /// Unread conversations in `selection` (within the active account).
    fn folder_unread_count(&self, selection: &FolderSelection) -> usize {
        match selection {
            FolderSelection::Role(role) => {
                self.store.unread_count(self.active_account.as_deref(), *role)
            }
            FolderSelection::Custom {
                account_id,
                mailbox_name,
            } => self.store.custom_folder_unread_count(account_id, mailbox_name),
        }
    }

    /// Marks every conversation in `selection` read: the cached threads at once,
    /// then the server. Real mailboxes are marked wholesale (`1:*`) so messages that
    /// were never downloaded are read too. Archive is not: Gmail's All Mail also
    /// holds the Inbox.
    fn mark_folder_read(&mut self, selection: FolderSelection, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .store
            .filtered_threads_for_selection(
                self.active_account.as_deref(),
                &selection,
                FilterMode::Unread,
                "",
                None,
            )
            .into_iter()
            .map(|idx| self.store.threads[idx].id.clone())
            .collect();
        let changed = self.store.mark_threads_read(&ids);
        if !self.demo_mode {
            if let Some(db) = &self.db
                && let Ok(refs) = db.mark_threads_read(&ids)
            {
                for ((account_id, mailbox), uids) in group_by_mailbox(refs) {
                    self.submit_imap(&account_id, ImapCommand::MarkRead { mailbox, uids });
                }
            }
            if selection != FolderSelection::Role(FolderRole::Archive) {
                for (account_id, mailbox, _) in self.mailboxes_for_selection(&selection) {
                    self.submit_imap(&account_id, ImapCommand::MarkAllRead { mailbox });
                }
            }
        }
        let name = match &selection {
            FolderSelection::Role(role) => role.display_name().to_string(),
            FolderSelection::Custom { mailbox_name, .. } => mailbox_name.clone(),
        };
        self.set_status(format!(
            "Marked {changed} conversation{} read in {name}",
            if changed == 1 { "" } else { "s" }
        ));
        cx.notify();
    }

    fn open_folder(&mut self, selection: FolderSelection, cx: &mut Context<Self>) {
        self.close_drawer(cx);
        match selection {
            FolderSelection::Custom {
                account_id,
                mailbox_name,
            } => self.select_custom_folder(account_id, mailbox_name, cx),
            FolderSelection::Role(role) => {
                self.folder_selection = FolderSelection::Role(role);
                self.search_scope_changed(cx);
                self.ensure_valid_selection(cx);
                self.sync_role_if_empty(role, cx);
                cx.notify();
            }
        }
    }

    /// Scopes the app to one account (`Some`) or the unified view (`None`).
    fn open_account(&mut self, account_id: Option<String>, cx: &mut Context<Self>) {
        self.close_drawer(cx);
        match &self.folder_selection {
            FolderSelection::Custom { account_id: owner, .. }
                if account_id.as_deref() != Some(owner.as_str()) =>
            {
                self.folder_selection = FolderSelection::Role(FolderRole::Inbox);
            }
            _ => {}
        }
        self.active_account = account_id;
        self.search_scope_changed(cx);
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    fn render_left_rail(
        &self,
        theme: &FilamentTheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover_bg = theme.hover;
        let pressed_bg = theme.pressed;
        let drop_bg = theme.sig.opacity(0.18);
        let mut folder_list = div().flex().flex_col();
        for role in self.rail_roles() {
            let active = self.folder_selection == FolderSelection::Role(role);
            let unread = self.rail_count(role);
            let row_bg = if active {
                theme.selected
            } else {
                gpui::transparent_black()
            };
            let label_color = if active { theme.ink } else { theme.mute };

            folder_list = folder_list.child(
                div()
                    .id(SharedString::from(format!("folder-{}", role.display_name())))
                    .h(theme.sp(34.0))
                    .pr(px(14.0))
                    .bg(row_bg)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(!active, |row| {
                        row.hover(move |s| s.bg(hover_bg))
                            .active(move |s| s.bg(pressed_bg))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_folder(FolderSelection::Role(role), cx);
                    }))
                    .drag_over::<ThreadDrag>(move |s, _, _, _| s.bg(drop_bg))
                    .on_drop(cx.listener(move |this, drag: &ThreadDrag, _, cx| {
                        this.drop_on_folder(drag, FolderSelection::Role(role), cx);
                    }))
                    .context_menu(ContextTarget::Folder(FolderSelection::Role(role)), cx)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .h_full()
                            .gap(px(11.0))
                            .child(div().w(px(3.0)).h_full().bg(if active {
                                theme.sig
                            } else {
                                gpui::transparent_black()
                            }))
                            .child(
                                div()
                                    .text_color(label_color)
                                    .text_size(theme.sz(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(role.display_name()),
                            ),
                    )
                    .child(
                        div()
                            .text_color(if unread > 0 { theme.ink } else { theme.mute })
                            .text_size(theme.sz(12.0))
                            .child(if unread > 0 {
                                format!("{unread}")
                            } else {
                                String::new()
                            }),
                    ),
            );
        }

        let unified_active = self.active_account.is_none();
        let mut account_list = div().flex().flex_col().child(
            div()
                .id("acc-unified")
                .h(theme.sp(34.0))
                .pr(px(14.0))
                .bg(if unified_active {
                    theme.selected
                } else {
                    gpui::transparent_black()
                })
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .when(!unified_active, |row| {
                    row.hover(move |s| s.bg(hover_bg))
                        .active(move |s| s.bg(pressed_bg))
                })
                .on_click(cx.listener(|this, _, _, cx| this.open_account(None, cx)))
                .context_menu(ContextTarget::Account(None), cx)
                .child(
                    div()
                        .h_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(11.0))
                        .child(div().w(px(3.0)).h_full().bg(if unified_active {
                            theme.sig
                        } else {
                            gpui::transparent_black()
                        }))
                        .child(fl_status_square(StatusKind::Active, theme))
                        .child(
                            div()
                                .text_color(if unified_active { theme.ink } else { theme.mute })
                                .text_size(theme.sz(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .child("All accounts"),
                        ),
                ),
        );

        for (acc_idx, acc) in self.store.accounts.iter().enumerate() {
            let acc_id = acc.id.clone();
            let active = self.active_account.as_deref() == Some(acc.id.as_str());
            let unread = self.store.account_unread_count(&acc.id);
            let acc_color = theme.account_color(acc_idx);
            let status_dot: AnyElement = match &acc.status {
                AccountStatus::Connected => div()
                    .w(px(8.0))
                    .h(px(8.0))
                    .flex_shrink_0()
                    .bg(acc_color)
                    .into_any_element(),
                AccountStatus::Syncing => div()
                    .w(px(8.0))
                    .h(px(8.0))
                    .flex_shrink_0()
                    .border_1()
                    .border_color(acc_color)
                    .into_any_element(),
                AccountStatus::NeedsAuth(_) => {
                    fl_status_square(StatusKind::Warning, theme).into_any_element()
                }
                AccountStatus::Error(_) => {
                    fl_status_square(StatusKind::Error, theme).into_any_element()
                }
            };
            let problem_badge = account_problems::badge_word(&acc.status, acc.provider.oauth_only());
            let (badge_text, badge_color) = match problem_badge {
                Some((word, true)) => (word.to_string(), theme.warn),
                Some((word, false)) => (word.to_string(), theme.danger),
                _ if unread > 0 => (format!("{unread}"), theme.mute),
                _ => (String::new(), theme.mute),
            };
            let badge_acc_id = acc.id.clone();

            account_list = account_list.child(
                div()
                    .id(SharedString::from(format!("acc-{}", acc.id)))
                    .h(theme.sp(40.0))
                    .pr(px(14.0))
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
                    .when(!active, |row| {
                        row.hover(move |s| s.bg(hover_bg))
                            .active(move |s| s.bg(pressed_bg))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_account(Some(acc_id.clone()), cx);
                    }))
                    .context_menu(ContextTarget::Account(Some(acc.id.clone())), cx)
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(11.0))
                            .min_w_0()
                            .child(div().w(px(3.0)).h_full().flex_shrink_0().bg(if active {
                                theme.sig
                            } else {
                                gpui::transparent_black()
                            }))
                            .child(status_dot)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    // Two 13px lines fit the row at the spec's leading.
                                    .line_height(theme.text_leading(filament_ui::TextStep::Value))
                                    .child(
                                        div()
                                            .text_color(if active { theme.ink } else { theme.mute })
                                            .text_size(theme.sz(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .child(acc.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.mute)
                                            .text_size(theme.sz(11.0))
                                            .truncate()
                                            .child(acc.email.clone()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("acc-badge-{}", acc.id)))
                            .text_color(badge_color)
                            .text_size(theme.sz(12.0))
                            .when(problem_badge.is_some(), |badge| {
                                // The word opens the account's problem in the banner;
                                // the row's height around it is the target.
                                badge
                                    .h(theme.target(32.0))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .active(|s| s.opacity(0.7))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.show_account_problem(&badge_acc_id, cx);
                                    }))
                            })
                            .child(if problem_badge.is_some() {
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .border_1()
                                    .border_color(badge_color.opacity(0.6))
                                    .child(badge_text)
                                    .into_any_element()
                            } else {
                                badge_text.into_any_element()
                            }),
                    ),
            );
        }

        let rows = self.custom_folder_rows();
        let mut custom_list = div().flex().flex_col();
        for (idx, row) in rows.iter().enumerate() {
            let mb = &row.mailbox;
            let acc_id = mb.account_id.clone();
            let mb_name = mb.name.clone();
            let active = matches!(
                &self.folder_selection,
                FolderSelection::Custom { account_id, mailbox_name }
                if *account_id == mb.account_id && *mailbox_name == mb.name
            );
            let unread = self.store.custom_folder_unread_count(&mb.account_id, &mb.name);
            let indent = (row.depth.min(4) as f32) * 12.0;
            let row_label = self.folder_row_label(&rows, row);

            // A fixed-width slot keeps labels aligned whether or not a row has a chevron.
            let chevron: AnyElement = if row.has_children {
                let (toggle_acc, toggle_name) = (mb.account_id.clone(), mb.name.clone());
                div()
                    .id(SharedString::from(format!("custom-mb-toggle-{idx}")))
                    .w(px(18.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(pressed_bg))
                    .tooltip(fl_tooltip(
                        if row.collapsed { "Show sub-folders" } else { "Hide sub-folders" },
                        None,
                        theme,
                    ))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_folder_collapsed(toggle_acc.clone(), toggle_name.clone(), cx);
                    }))
                    .child(fl_icon(
                        if row.collapsed { Icon::ChevronRight } else { Icon::ChevronDown },
                        theme.sf(12.0),
                        theme.mute,
                    ))
                    .into_any_element()
            } else {
                div().w(px(18.0)).flex_shrink_0().into_any_element()
            };

            custom_list = custom_list.child(
                div()
                    .id(SharedString::from(format!("custom-mb-{idx}")))
                    .h(theme.sp(32.0))
                    .pr(px(14.0))
                    .bg(if active {
                        theme.selected
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(!active, |row| {
                        row.hover(move |s| s.bg(hover_bg))
                            .active(move |s| s.bg(pressed_bg))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_custom_folder(acc_id.clone(), mb_name.clone(), cx);
                    }))
                    .drag_over::<ThreadDrag>(move |s, _, _, _| s.bg(drop_bg))
                    .on_drop({
                        let selection = FolderSelection::Custom {
                            account_id: mb.account_id.clone(),
                            mailbox_name: mb.name.clone(),
                        };
                        cx.listener(move |this, drag: &ThreadDrag, _, cx| {
                            this.drop_on_folder(drag, selection.clone(), cx);
                        })
                    })
                    .context_menu(
                        ContextTarget::Folder(FolderSelection::Custom {
                            account_id: mb.account_id.clone(),
                            mailbox_name: mb.name.clone(),
                        }),
                        cx,
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .child(div().w(px(3.0)).h_full().flex_shrink_0().bg(if active {
                                theme.sig
                            } else {
                                gpui::transparent_black()
                            }))
                            .child(div().w(px(7.0 + indent)).flex_shrink_0())
                            .child(chevron)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(if active { theme.ink } else { theme.mute })
                                    .text_size(theme.sz(12.5))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(row_label),
                            ),
                    )
                    .child(
                        div()
                            .text_color(if unread > 0 { theme.ink } else { theme.mute })
                            .text_size(theme.sz(11.5))
                            .child(if unread > 0 {
                                format!("{unread}")
                            } else {
                                String::new()
                            }),
                    ),
            );
        }

        let mut rail_scroll = div()
            .id("left-rail-scroll")
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(14.0))
                    .pt(px(8.0))
                    .pb(px(4.0))
                    .text_color(theme.mute)
                    .text_size(theme.sz(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Mailboxes"),
            )
            .child(folder_list)
            .child(
                div()
                    .px(px(14.0))
                    .pt(px(16.0))
                    .pb(px(4.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(if self.demo_mode {
                                "Accounts (sample)"
                            } else {
                                "Accounts"
                            }),
                    )
                    .child(
                        fl_button_with_icon(
                            "btn-add-account",
                            Icon::Plus,
                            "Add",
                            None,
                            ButtonVariant::Ghost,
                            theme,
                        )
                        .h(theme.target(32.0))
                        .my(px(-5.0))
                        .px(px(6.0))
                        .gap(px(4.0))
                        .on_click(cx.listener(|this, _, _, cx| this.open_add_account(cx))),
                    ),
            )
            .child(account_list);

        if !self.store.accounts.is_empty() && !self.show_onboarding {
            let folders_collapsed = self.folders_collapsed;
            rail_scroll = rail_scroll.child(
                div()
                    .id("rail-folders-header")
                    .pl(px(8.0))
                    .pr(px(14.0))
                    .pt(px(16.0))
                    .pb(px(4.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("btn-folders-toggle")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .px(px(4.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .active(move |s| s.bg(pressed_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.folders_collapsed = !this.folders_collapsed;
                                cx.notify();
                            }))
                            .child(fl_icon(
                                if folders_collapsed { Icon::ChevronRight } else { Icon::ChevronDown },
                                theme.sf(12.0),
                                theme.mute,
                            ))
                            .child(
                                div()
                                    .text_color(theme.mute)
                                    .text_size(theme.sz(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Folders"),
                            ),
                    )
                    .child(
                        fl_icon_button(
                            "btn-new-folder",
                            Icon::Plus,
                            "New folder",
                            None,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .w(theme.target(32.0))
                        .h(theme.target(32.0))
                        .my(px(-5.0))
                        .on_click(cx.listener(|this, _, _, cx| this.open_new_folder_dialog(cx))),
                    ),
            );
            if !folders_collapsed {
                rail_scroll = rail_scroll.child(custom_list);
            }
        }

        div()
            .w(px(width))
            .flex_shrink_0()
            .h_full()
            .bg(theme.surf)
            .border_r_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(12.0))
                    .child(
                        fl_button_with_icon(
                            "btn-compose",
                            Icon::Compose,
                            "Compose",
                            None,
                            ButtonVariant::Signal,
                            theme,
                        )
                        .w_full()
                        .h(theme.sp(34.0))
                        .tooltip(fl_tooltip("Compose new message", self.hint(Command::Compose), theme))
                        .on_click(cx.listener(|this, _, _, cx| this.open_compose(cx))),
                    ),
            )
            // Overlay bar: no reserved gutter, so a selected row's fill reaches the
            // rail's edge. Rows keep 14px of right padding, wider than the bar.
            .child(fl_yscroll_overlay(&self.rail_scroll, theme, "rail-sb", rail_scroll).flex_1())
    }

    fn render_thread_list(
        &self,
        theme: &FilamentTheme,
        visible: Arc<Vec<usize>>,
        width: f32,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let search_focused = self.active_input == ActiveInput::Search;

        let filter_active = self.filter_mode != FilterMode::All;
        let filter_menu_open = self
            .context_menu
            .as_ref()
            .is_some_and(|m| *m.target() == ContextTarget::FilterMenu);
        let filter_button = div()
            .id("btn-filter")
            .h(theme.sp(34.0))
            .px(px(10.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .border_1()
            .border_color(if filter_active {
                theme.sig
            } else {
                theme.line2
            })
            .bg(if filter_menu_open { theme.selected } else { theme.surf })
            .text_color(if filter_active { theme.ink } else { theme.mute })
            .text_size(theme.sz(12.5))
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover))
            .active(|s| s.bg(theme.pressed))
            .fl_focusable(theme)
            .when(!filter_menu_open, |b| {
                b.tooltip(fl_tooltip("Filter conversations", None, theme))
            })
            .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                this.open_context_menu(ev.position(), ContextTarget::FilterMenu, cx);
            }))
            .child(self.filter_mode.label())
            .child(fl_icon(Icon::ChevronDown, theme.sf(12.0), theme.mute));

        let search_bar = div()
            .w_full()
            .px(px(12.0))
            .pt(px(10.0))
            .pb(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .id("search-box")
                    .h(theme.sp(34.0))
                    .flex_1()
                    .min_w_0()
                    .px(px(10.0))
                    .bg(theme.surf)
                    .fl_field_edge(FieldState::focused(search_focused), theme)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_input = ActiveInput::Search;
                        cx.notify();
                    }))
                    .context_menu(ContextTarget::Input(ActiveInput::Search), cx)
                    .child(fl_icon(Icon::Search, theme.sf(13.0), theme.mute))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .editor_pointer(ActiveInput::Search, cx)
                            .child(self.search_query.render_content(
                                "Search messages…",
                                search_focused,
                                false,
                                false,
                                13.0,
                                18.0,
                                theme,
                            )),
                    )
                    .when(!self.search_query.is_empty(), |bar| {
                        bar.child(
                            fl_icon_button(
                                "btn-clear-search",
                                Icon::Close,
                                "Clear search",
                                None,
                                ButtonVariant::Ghost,
                                None,
                                theme,
                            )
                            .w(theme.sp(22.0))
                            .h(theme.sp(22.0))
                            .flex_shrink_0()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.clear_search(cx)
                            })),
                        )
                    }),
            )
            .child(filter_button);

        let empty_footer = if visible.is_empty() {
            self.list_footer()
        } else {
            None
        };
        let list_body: AnyElement = if let Some(outbox) =
            self.render_outbox_list(theme, mobile, visible.is_empty(), cx)
        {
            outbox
        } else if visible.is_empty() {
            div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(20.0))
                .child(
                    fl_panel(theme, false, false)
                        .p(px(20.0))
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_color(theme.ink)
                                .text_size(theme.sz(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .child("Nothing here yet."),
                        )
                        .child(
                            div()
                                .text_color(theme.mute)
                                .text_size(theme.sz(13.0))
                                .child(empty_list_message(empty_footer)),
                        )
                        .when_some(
                            empty_footer.and_then(|footer| {
                                empty_list_action(footer).map(|label| (footer, label))
                            }),
                            |panel, (footer, label)| {
                                panel.child(
                                    div().pt(px(4.0)).child(
                                        fl_button(
                                            "btn-load-older-empty",
                                            label,
                                            None,
                                            ButtonVariant::Secondary,
                                            theme,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.activate_list_footer(footer, cx);
                                        })),
                                    ),
                                )
                            },
                        ),
                )
                .into_any_element()
        } else {
            let visible_indices = visible.clone();
            let theme_copy = *theme;
            let selected_id = self.selected_thread_id.clone();
            let menu_thread_id = self.context_thread_id().map(str::to_string);
            let compact = self.config.compact_list && !mobile;
            let row_h = theme.sf(if compact {
                62.0
            } else if mobile {
                88.0
            } else {
                82.0
            });
            let footer = self.list_footer();
            // Reaching the end fetches more on its own only in the plain view: under
            // Unread or Flagged a batch may add no rows and the end would stay in sight.
            let auto_load =
                footer == Some(ListFooter::More) && self.filter_mode == FilterMode::All;
            let spinner_frame = self.spinner_frame;
            let folder_name = match &self.folder_selection {
                FolderSelection::Role(role) => role.display_name().to_string(),
                FolderSelection::Custom { mailbox_name, .. } => mailbox_name.clone(),
            };

            let list_scroll = self.thread_list_scroll.0.borrow().base_handle.clone();
            let mut list = uniform_list(
                "thread-list",
                visible_indices.len() + usize::from(footer.is_some()),
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let mut rows = Vec::with_capacity(range.len());
                    let times = this.time_ctx();
                    for vis_idx in range {
                        if vis_idx >= visible_indices.len() {
                            let Some(footer) = footer else { continue };
                            if auto_load {
                                // Start the fetch after this frame, not while laying it out.
                                let app = cx.entity().downgrade();
                                cx.defer(move |cx| {
                                    let _ = app.update(cx, |app, cx| app.load_older(cx));
                                });
                            }
                            rows.push(render_list_footer(
                                footer,
                                &folder_name,
                                row_h,
                                spinner_frame,
                                &theme_copy,
                                cx,
                            ));
                            continue;
                        }
                        let thread_idx = visible_indices[vis_idx];
                        let thread = &this.store.threads[thread_idx];
                        let thread_id = thread.id.clone();
                        let in_multi = this.selection_bar_visible()
                            && this.multi_selected.contains(&thread.id);
                        let is_selected = if this.selection_bar_visible() {
                            in_multi
                        } else {
                            selected_id.as_deref() == Some(thread.id.as_str())
                        };
                        let drag_ids: Vec<String> = if in_multi {
                            this.multi_selected.clone()
                        } else {
                            vec![thread.id.clone()]
                        };
                        let drag_theme = theme_copy.clone();
                        let drag_label = moving::drag_label(&drag_ids, &this.store);
                        let show_account_chip =
                            this.active_account.is_none() && this.store.accounts.len() > 1;
                        let account_badge = show_account_chip.then(|| {
                            let acc_idx = this
                                .store
                                .accounts
                                .iter()
                                .position(|a| a.id == thread.account_id)
                                .unwrap_or(0);
                            let label = this
                                .store
                                .account_by_id(&thread.account_id)
                                .map(|a| {
                                    let t = a.label.trim();
                                    if t.is_empty() {
                                        a.email.clone()
                                    } else {
                                        t.to_string()
                                    }
                                })
                                .unwrap_or_else(|| thread.account_id.clone());
                            (label, theme_copy.account_color(acc_idx))
                        });
                        let msg_count = thread.messages.len();
                        let sender_name = thread.latest_sender_short().to_string();
                        let avatar = Avatar::of(
                            avatars::subject(thread, &this.store.self_emails(&thread.account_id))
                                .unwrap_or(&Address::from_email("unknown@unknown")),
                            &theme_copy,
                        );
                        let row_time = this
                            .snooze_row_time(thread, &times)
                            .unwrap_or_else(|| times.thread(thread));

                        let is_menu_target = menu_thread_id.as_deref() == Some(thread.id.as_str());
                        let row_bg = if is_selected {
                            theme_copy.selected
                        } else if is_menu_target {
                            // The row a context menu is open on keeps a hover fill.
                            theme_copy.hover
                        } else {
                            gpui::transparent_black()
                        };
                        // Unread: ink + semibold + dot. Read: everything in mute at normal
                        // weight. (line2 is never used for text: ~3.4:1 on dark bg.)
                        let unread = thread.unread;
                        let (text_fg, text_weight) = if unread {
                            (theme_copy.ink, FontWeight::SEMIBOLD)
                        } else {
                            (theme_copy.mute, FontWeight::NORMAL)
                        };

                        let mut col = div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .pl(px(11.0))
                            .pr(px(14.0))
                            .py(px(if compact { 7.0 } else { 9.0 }))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .flex_shrink_0()
                                                    .bg(if unread {
                                                        theme_copy.ink
                                                    } else {
                                                        gpui::transparent_black()
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_color(text_fg)
                                                    .text_size(theme_copy.sz(13.0))
                                                    .font_weight(text_weight)
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .child(this.search_marked_sender(
                                                        sender_name,
                                                        thread
                                                            .messages
                                                            .last()
                                                            .map_or("", |m| m.from.email.as_str()),
                                                        &theme_copy,
                                                    )),
                                            )
                                            .when(msg_count > 1, |row| {
                                                row.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .bg(theme_copy.surf2)
                                                        .text_color(theme_copy.mute)
                                                        .text_size(theme_copy.sz(11.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(format!("{msg_count}")),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            .flex_shrink_0()
                                            .when(thread.flagged, |row| {
                                                row.child(fl_icon(
                                                    Icon::FlagFilled,
                                                    theme_copy.sf(12.0),
                                                    theme_copy.warn,
                                                ))
                                            })
                                            .child(
                                                div()
                                                    .text_color(text_fg)
                                                    .text_size(theme_copy.sz(12.0))
                                                    .font_weight(text_weight)
                                                    .whitespace_nowrap()
                                                    .child(row_time),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_color(text_fg)
                                            .text_size(theme_copy.sz(13.0))
                                            .font_weight(text_weight)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(this.search_marked(
                                                thread.subject.clone(),
                                                search::Part::Subject,
                                                &theme_copy,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            .when(thread.has_attachments(), |row| {
                                                row.child(fl_icon(
                                                    Icon::Paperclip,
                                                    theme_copy.sf(12.0),
                                                    theme_copy.mute,
                                                ))
                                            })
                                            .when_some(account_badge, |row, (acc_label, acc_color)| {
                                                row.child(
                                                    div()
                                                        .flex()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(5.0))
                                                        .px(px(6.0))
                                                        .py(px(1.5))
                                                        .bg(theme_copy.surf2)
                                                        .child(
                                                            div()
                                                                .w(px(6.0))
                                                                .h(px(6.0))
                                                                .flex_shrink_0()
                                                                .bg(acc_color),
                                                        )
                                                        .child(
                                                            div()
                                                                .max_w(px(84.0))
                                                                .overflow_hidden()
                                                                .whitespace_nowrap()
                                                                .text_ellipsis()
                                                                .text_color(theme_copy.mute)
                                                                .text_size(theme_copy.sz(11.0))
                                                                .child(acc_label),
                                                        ),
                                                )
                                            }),
                                    ),
                            );

                        if !compact {
                            col = col.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_color(theme_copy.mute)
                                    .text_size(theme_copy.sz(12.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(this.search_marked(
                                        thread.snippet.clone(),
                                        search::Part::Body,
                                        &theme_copy,
                                    )),
                            );
                        }

                        rows.push(this.swipe_row(
                            div()
                                .id(SharedString::from(format!("row-{}", thread.id)))
                                .h(px(row_h))
                                .w_full()
                                .overflow_hidden()
                                .bg(row_bg)
                                .border_b_1()
                                .border_color(theme_copy.line.opacity(0.45))
                                .flex()
                                .flex_row()
                                .cursor_pointer()
                                .when(!is_selected, |row| {
                                    row.hover(|s| s.bg(theme_copy.hover))
                                        .active(|s| s.bg(theme_copy.pressed))
                                })
                                .on_mouse_down(
                                    MouseButton::Right,
                                    this.thread_row_right_click(thread_id.clone(), cx),
                                )
                                .when(!this.mobile_layout, |row| {
                                    row.on_drag(
                                        ThreadDrag { ids: drag_ids },
                                        move |_, _, _, cx| {
                                            let label = drag_label.clone();
                                            let theme = drag_theme.clone();
                                            cx.new(|_| DragGhost::new(label, theme))
                                        },
                                    )
                                })
                                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                                    if this.compose_open && !this.mobile_layout {
                                        // The editor holds the reading pane.
                                        this.set_status("Send, save or close your message to read other mail");
                                        cx.notify();
                                        return;
                                    }
                                    this.click_thread_row(thread_id.clone(), ev, cx);
                                }))
                                .child(div().w(px(3.0)).h_full().flex_shrink_0().bg(
                                    if is_selected {
                                        theme_copy.sig
                                    } else {
                                        gpui::transparent_black()
                                    },
                                ))
                                .child(this.render_row_select_box(
                                    &thread.id, &avatar, mobile, &theme_copy, cx,
                                ))
                                .child(col),
                            &thread.id,
                            width,
                            row_h,
                            &theme_copy,
                            cx,
                        ))
                    }
                    rows
                }),
            )
            .track_scroll(self.thread_list_scroll.clone())
            .flex_1()
            .min_h_0()
            .w_full();
            list.style().scrollbar_width = Some(px(SCROLLBAR_SIZE).into());
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(list)
                .child(fl_scrollbar("thread-list-sb", &list_scroll, &theme_copy))
                .into_any_element()
        };

        let mut container = div()
            .id("thread-list-container")
            .bg(theme.bg)
            .flex()
            .flex_col();
        if mobile {
            container = container
                .flex_1()
                .w_full()
                .min_h_0()
                .on_scroll_wheel(cx.listener(|this, event, _, cx| {
                    this.handle_mobile_pull_scroll(event, cx);
                }));
            container = container
                .children(self.render_search_scope(theme, true, width, cx))
                .children(self.render_search_suggestions(theme, true, width, cx));
            container = container.children(self.render_sync_status(theme, true, cx));
            container = container.children(self.render_empty_folder_bar(theme, cx));
            if let Some(pull) = self.render_mobile_pull_indicator(theme, width) {
                container = container.child(pull);
            }
        } else {
            container = container
                .w(px(width))
                .flex_shrink_0()
                .h_full()
                .border_r_1()
                .border_color(theme.line)
                .child(if self.selection_bar_visible() {
                    self.render_selection_bar(theme, cx)
                } else {
                    search_bar.into_any_element()
                })
                .children(
                    (!self.selection_bar_visible())
                        .then(|| self.render_search_scope(theme, false, width, cx))
                        .flatten(),
                )
                .children(self.render_error_banner(ErrorScope::List, theme, cx))
                .children(self.render_sync_status(theme, false, cx))
                .children(self.render_empty_folder_bar(theme, cx));
        }
        container.child(list_body)
    }

    fn render_collapsed_message_card(
        &self,
        msg: &Message,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let preview = Self::plain_text_of_message(msg)
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string();
        let msg_id = msg.id.clone();
        let when = self.time_ctx().message(msg);
        let card = div()
            .id(SharedString::from(format!("msg-collapsed-{}", msg.id)))
            .py(px(10.0))
            .px(px(8.0))
            .border_b_1()
            .border_color(theme.line.opacity(0.45))
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover))
            .active(|s| s.bg(theme.pressed))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_message_collapsed(msg_id.clone(), cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.sz(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_nowrap()
                            .child(msg.from.display_full()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(theme.mute)
                            .text_size(theme.sz(12.0))
                            .child(preview),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .when(!msg.visible_attachments_indexed().is_empty(), |row| {
                        row.child(fl_icon(Icon::Paperclip, theme.sf(12.0), theme.mute))
                    })
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(12.0))
                            .whitespace_nowrap()
                            .child(when),
                    ),
            );
        // Padding sits outside the rule so the next message's header starts
        // exactly at this child's bottom (used by the sticky-header math).
        div().pb(px(16.0)).child(card)
    }

    fn render_message_header(
        &self,
        msg: &Message,
        collapsible: bool,
        id_suffix: &str,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let join = |list: &[Address]| {
            list.iter()
                .map(|a| a.display_full())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let to_line = join(&msg.to);
        let cc_line = join(&msg.cc);
        // The pinned copy of a header only repeats the sender; its details stay with
        // the message it belongs to.
        let pinned = !id_suffix.is_empty();
        let expanded = !pinned && self.expanded_headers.contains(&msg.id);
        let times = self.time_ctx();
        let full_date = times.full(msg);
        let when = times.message(msg);
        let menu_target = ContextTarget::MessageMenu(msg.id.clone());
        let menu_open = self
            .context_menu
            .as_ref()
            .is_some_and(|m| *m.target() == menu_target && !m.in_top_bar());

        let mut summary = if to_line.is_empty() {
            "to undisclosed recipients".to_string()
        } else {
            format!("to {to_line}")
        };
        if !cc_line.is_empty() {
            summary.push_str(&format!(" · cc {cc_line}"));
        }
        let toggle_id = msg.id.clone();
        let summary_row = div()
            .id(SharedString::from(format!("hdr-summary-{}{id_suffix}", msg.id)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .min_w_0()
            .when(!pinned, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme.hover))
                    .active(|s| s.bg(theme.pressed))
                    .tooltip(fl_tooltip(
                        if expanded { "Hide details" } else { "Show details" },
                        None,
                        theme,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.expanded_headers.remove(&toggle_id) {
                            this.expanded_headers.insert(toggle_id.clone());
                        }
                        cx.notify();
                    }))
            })
            .when(!pinned, |d| {
                d.child(fl_icon(
                    if expanded { Icon::ChevronDown } else { Icon::ChevronRight },
                    theme.sf(12.0),
                    theme.mute,
                ))
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_color(theme.mute)
                    .text_size(theme.sz(12.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(summary),
            );

        let detail_row = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(48.0))
                        .flex_shrink_0()
                        .text_color(theme.mute)
                        .text_size(theme.sz(12.0))
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.ink)
                        .text_size(theme.sz(12.0))
                        .line_height(theme.sz(17.0))
                        .child(value),
                )
        };

        let mut details = None;
        if expanded {
            let mut col = div()
                .ml(px(16.0))
                .mt(px(4.0))
                .px(px(12.0))
                .py(px(8.0))
                .bg(theme.surf)
                .border_1()
                .border_color(theme.line.opacity(0.6))
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(detail_row("From", msg.from.display_full()));
            if !to_line.is_empty() {
                col = col.child(detail_row("To", to_line.clone()));
            }
            if !cc_line.is_empty() {
                col = col.child(detail_row("Cc", cc_line.clone()));
            }
            if !msg.reply_to.is_empty() && join(&msg.reply_to) != msg.from.display_full() {
                col = col.child(detail_row("Reply-to", join(&msg.reply_to)));
            }
            if !full_date.is_empty() {
                col = col.child(detail_row("Date", full_date.clone()));
            }
            details = Some(col);
        }

        let mut actions = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0));
        if msg.folder == FolderRole::Drafts {
            let msg_id = msg.id.clone();
            actions = actions.child(
                fl_button(
                    SharedString::from(format!("edit-draft-{}{id_suffix}", msg.id)),
                    "Edit draft",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .h(theme.target(32.0))
                .my(px(-5.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_draft_in_compose(msg_id.clone(), cx);
                })),
            );
        }
        if collapsible {
            let msg_id = msg.id.clone();
            actions = actions.child(
                fl_button(
                    SharedString::from(format!("collapse-msg-{}{id_suffix}", msg.id)),
                    "Collapse",
                    None,
                    ButtonVariant::Ghost,
                    theme,
                )
                .h(theme.target(32.0))
                .my(px(-5.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_message_collapsed(msg_id.clone(), cx);
                })),
            );
        }
        actions = actions
            .child(
                div()
                    .id(SharedString::from(format!("hdr-date-{}{id_suffix}", msg.id)))
                    .text_color(theme.mute)
                    .text_size(theme.sz(12.0))
                    .whitespace_nowrap()
                    .when(!full_date.is_empty(), |d| {
                        d.tooltip(fl_tooltip(full_date.clone(), None, theme))
                    })
                    .child(when),
            )
            .child(
                fl_icon_button_untipped(
                    SharedString::from(format!("hdr-more-{}{id_suffix}", msg.id)),
                    Icon::More,
                    ButtonVariant::Ghost,
                    Some(theme.mute),
                    theme,
                )
                .w(theme.target(32.0))
                .h(theme.target(32.0))
                .my(px(-4.0))
                .when(menu_open, |b| b.bg(theme.selected))
                .when(!menu_open, |b| b.tooltip(fl_tooltip("More actions", None, theme)))
                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    this.open_context_menu(ev.position(), menu_target.clone(), cx);
                })),
            );

        div()
            .pt(px(16.0))
            .pb(px(4.0))
            .flex()
            .flex_col()
            .context_menu(
                ContextTarget::Message {
                    message_id: msg.id.clone(),
                    plain_body: false,
                },
                cx,
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(Avatar::of(&msg.from, theme).render(theme.sf(24.0), 11.0, theme))
                            .child(
                                div()
                                    .text_color(theme.ink)
                                    .text_size(theme.sz(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(msg.from.display_full()),
                            )
                            .children(
                                (!pinned)
                                    .then(|| self.unsubscribe_header_control(msg, theme, cx))
                                    .flatten(),
                            ),
                    )
                    .child(actions),
            )
            .child(summary_row)
            .children(details)
    }

    fn render_message_body(
        &self,
        msg: &Message,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let body_el: AnyElement = if self.config.prefer_html && msg.raw_html.is_some() {
            let key = self.html_view_key(msg);
            if let Some(view) = self.html_views.get(&key) {
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(view.clone())
                    .children(self.html_quote_toggle(msg, view, theme, cx))
                    .into_any_element()
            } else {
                div()
                    .text_color(theme.mute)
                    .text_size(px(13.0))
                    .child("Rendering HTML…")
                    .into_any_element()
            }
        } else {
            let pkey = format!("{}|{:?}|{}", msg.id, self.theme_mode, self.zoom_percent);
            let cached = self.plain_views.get(&pkey);
            let mut si = 0usize;
            let mut body_col = div().flex().flex_col().gap(px(10.0));
            let quotes = self.plain_quote_section(msg);
            for (block_index, block) in msg.body_blocks.iter().enumerate() {
                if let Some((start, shown)) = quotes
                    && block_index == start
                {
                    body_col = body_col.child(self.render_quote_toggle(&msg.id, shown, theme, cx));
                    if !shown {
                        break;
                    }
                }
                match block {
                    BodyBlock::Heading(text) => {
                        let node: AnyElement = cached
                            .and_then(|v| v.get(si))
                            .map(|e| e.clone().into_any_element())
                            .unwrap_or_else(|| text.clone().into_any_element());
                        si += 1;
                        body_col = body_col.child(node);
                    }
                    BodyBlock::Paragraph(text) => {
                        let node: AnyElement = cached
                            .and_then(|v| v.get(si))
                            .map(|e| e.clone().into_any_element())
                            .unwrap_or_else(|| text.clone().into_any_element());
                        si += 1;
                        body_col = body_col.child(node);
                    }
                    BodyBlock::Quote(text) => {
                        let node: AnyElement = cached
                            .and_then(|v| v.get(si))
                            .map(|e| e.clone().into_any_element())
                            .unwrap_or_else(|| text.clone().into_any_element());
                        si += 1;
                        body_col = body_col.child(
                            div()
                                .pl(px(12.0))
                                .py(px(4.0))
                                .border_l_1()
                                .border_color(theme.line2)
                                .child(node),
                        );
                    }
                    BodyBlock::Code(text) => {
                        let node: AnyElement = cached
                            .and_then(|v| v.get(si))
                            .map(|e| e.clone().into_any_element())
                            .unwrap_or_else(|| text.clone().into_any_element());
                        si += 1;
                        body_col = body_col.child(
                            div()
                                .p(px(12.0))
                                .bg(theme.surf)
                                .border_1()
                                .border_color(theme.line)
                                .child(node),
                        );
                    }
                    BodyBlock::BulletList(items) => {
                        let mut list = div().flex().flex_col().gap(px(6.0)).pl(px(8.0));
                        for item in items {
                            let node: AnyElement = cached
                                .and_then(|v| v.get(si))
                                .map(|e| e.clone().into_any_element())
                                .unwrap_or_else(|| item.clone().into_any_element());
                            si += 1;
                            list = list.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_color(theme.mute)
                                            .text_size(px(14.0))
                                            .child("·"),
                                    )
                                    .child(div().flex_1().min_w_0().child(node)),
                            );
                        }
                        body_col = body_col.child(list);
                    }
                    BodyBlock::Divider => {
                        body_col = body_col.child(fl_divider_h(theme));
                    }
                }
            }
            body_col.into_any_element()
        };

        // Plain bodies get their own menu target (adds Copy / Select all for the body's
        // selectable text). The HTML body raises its own context-menu event instead.
        let body_is_html = self.config.prefer_html && msg.raw_html.is_some();
        let body_el = if body_is_html {
            body_el
        } else {
            div()
                .w_full()
                .min_w_0()
                .context_menu(
                    ContextTarget::Message {
                        message_id: msg.id.clone(),
                        plain_body: true,
                    },
                    cx,
                )
                .child(body_el)
                .into_any_element()
        };

        let mut inner = div()
            .pt(px(8.0))
            .pb(px(16.0))
            .border_b_1()
            .border_color(theme.line.opacity(0.45))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .context_menu(
                ContextTarget::Message {
                    message_id: msg.id.clone(),
                    plain_body: false,
                },
                cx,
            )
            .children(self.render_invite_card(msg, theme, cx))
            .child(body_el);

        let visible_attachments = msg.visible_attachments_indexed();
        if !visible_attachments.is_empty() {
            let mut att_section = div().flex().flex_col().gap(px(8.0));
            if visible_attachments.len() > 1 {
                let msg_id = msg.id.clone();
                let all_parts: Vec<(usize, String)> = visible_attachments
                    .iter()
                    .map(|(part_idx, att)| (*part_idx, att.filename.clone()))
                    .collect();
                att_section = att_section.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_color(theme.mute)
                                .text_size(theme.text(filament_ui::TextStep::Value))
                                .child(format!("{} attachments", visible_attachments.len())),
                        )
                        .child(
                            fl_button(
                                SharedString::from(format!("att-save-all-{}", msg.id)),
                                "Save all",
                                None,
                                ButtonVariant::Ghost,
                                theme,
                            )
                            .h(theme.target(32.0))
                            .my(px(-5.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_all_attachments(&msg_id, &all_parts);
                                cx.notify();
                            })),
                        ),
                );
            }
            // Pictures show as tiles that open the viewer; other files as chips.
            let (pictures, visible_attachments) =
                self.split_picture_attachments(&msg.id, visible_attachments);
            if !pictures.is_empty() {
                att_section =
                    att_section.child(self.render_picture_tiles(msg, &pictures, theme, cx));
            }
            let has_chips = !visible_attachments.is_empty();
            let mut att_row = div().flex().flex_row().flex_wrap().gap(px(8.0));
            for (part_index, att) in visible_attachments {
                let msg_id = msg.id.clone();
                let fname = att.filename.clone();
                att_row = att_row.child(
                    fl_button_with_icon(
                        SharedString::from(format!("att-{}-{part_index}", msg.id)),
                        Icon::Paperclip,
                        format!("{} · {}", att.filename, att.human_size()),
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .h(theme.target(32.0))
                    .tooltip(fl_tooltip(
                        "Open · right-click to Save",
                        None,
                        theme,
                    ))
                    .context_menu(
                        ContextTarget::Attachment {
                            message_id: msg.id.clone(),
                            part_index,
                            filename: att.filename.clone(),
                        },
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_attachment(&msg_id, Some(part_index), &fname);
                        cx.notify();
                    })),
                );
            }
            if has_chips {
                att_section = att_section.child(att_row);
            }
            inner = inner.child(att_section);
        }

        // Trailing padding is the gap before the next message, and it is part of
        // this child's bounds so a pinned header is pushed up as the next one arrives.
        div().pb(px(16.0)).child(inner)
    }

    fn render_reading_pane(
        &mut self,
        theme: &FilamentTheme,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.multi_selected.len() > 1 && !self.compose_open {
            return self.render_bulk_pane(theme, cx);
        }
        let Some(idx) = self.selected_thread_index() else {
            // Transparent: the shell paints the background and the field beneath.
            return div()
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
                                .px(px(24.0))
                                .py(px(16.0))
                                .child(
                                    div()
                                        .text_color(theme.mute)
                                        .text_size(theme.sz(14.0))
                                        .child("Select a conversation"),
                                ),
                        ),
                )
                .into_any_element();
        };

        self.ensure_thread_views(idx, theme, cx);
        let thread = &self.store.threads[idx];
        if self.reader_scroll_thread.as_deref() != Some(thread.id.as_str()) {
            self.reader_scroll_thread = Some(thread.id.clone());
            self.reader_scroll.set_offset(point(px(0.0), px(0.0)));
        }
        let account_label = self
            .store
            .account_by_id(&thread.account_id)
            .map(|a| format!("{} · {}", a.label, a.email))
            .unwrap_or_else(|| thread.account_id.clone());

        let latest_message_id = thread.messages.last().map(|m| m.id.clone());
        let menu_open_on = |target: &ContextTarget| {
            self.context_menu
                .as_ref()
                .is_some_and(|m| m.target() == target)
        };
        let forward_menu_open = menu_open_on(&ContextTarget::ForwardButton);
        let more_menu_open = latest_message_id
            .as_ref()
            .is_some_and(|id| menu_open_on(&ContextTarget::MessageMenu(id.clone())));

        // Labelled replies first, then the quiet icon group, then the overflow menu.
        let mut action_bar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                fl_button_with_icon(
                    "act-reply",
                    Icon::Reply,
                    "Reply",
                    None,
                    ButtonVariant::Primary,
                    theme,
                )
                .tooltip(fl_tooltip("Reply", self.hint(Command::Reply), theme))
                .on_click(cx.listener(|this, _, _, cx| this.focus_quick_reply(cx))),
            )
            .child(
                fl_button_with_icon(
                    "act-reply-all",
                    Icon::ReplyAll,
                    "Reply all",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .tooltip(fl_tooltip("Reply to everyone", self.hint(Command::ReplyAll), theme))
                .on_click(cx.listener(|this, _, _, cx| this.open_reply_all_compose(cx))),
            )
            .child(
                // No tooltip while its menu is open: it would sit on top of the menu.
                fl_button_with_icon(
                    "act-fwd",
                    Icon::Forward,
                    "Forward",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .when(!forward_menu_open, |b| {
                    b.tooltip(fl_tooltip(
                        "Forward · right-click for more",
                        self.hint(Command::Forward),
                        theme,
                    ))
                })
                .on_click(cx.listener(|this, _, _, cx| this.open_forward_compose(cx)))
                .context_menu(ContextTarget::ForwardButton, cx),
            );

        // The icon buttons wrap as one group, so a narrow reader puts them on a row
        // of their own instead of scattering them over three. The divider is only
        // drawn when the reader is wide enough to keep them beside the replies.
        let factor = theme.scale.clamp(0.9, 1.25);
        let actions_one_row = self.reader_width >= 620.0 * factor;
        let mut icon_group = div().flex().flex_row().items_center().gap(px(6.0));
        if !mobile {
            if actions_one_row {
                icon_group = icon_group.child(
                    div()
                        .w(px(1.0))
                        .h(theme.sp(20.0))
                        .mx(px(4.0))
                        .flex_shrink_0()
                        .bg(theme.line),
                );
            }
            icon_group = icon_group
                .child(
                    fl_icon_button(
                        "act-archive",
                        Icon::Archive,
                        "Archive",
                        self.hint(Command::Archive),
                        ButtonVariant::Ghost,
                        None,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.act_and_advance(cx, Self::archive_selected))),
                )
                .child(
                    fl_icon_button_hover(
                        "act-delete",
                        Icon::Trash,
                        if self.folder_selection == FolderSelection::Role(FolderRole::Trash) {
                            "Delete permanently"
                        } else {
                            "Move to Trash"
                        },
                        self.hint(Command::Delete),
                        ButtonVariant::Ghost,
                        Some(theme.mute),
                        theme.danger,
                        Some(theme.danger.opacity(0.12)),
                        None,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.act_and_advance(cx, Self::delete_selected))),
                )
                .child(
                    fl_icon_button(
                        "act-flag",
                        if thread.flagged {
                            Icon::FlagFilled
                        } else {
                            Icon::Flag
                        },
                        if thread.flagged { "Unflag" } else { "Flag" },
                        self.hint(Command::ToggleFlag),
                        ButtonVariant::Ghost,
                        thread.flagged.then_some(theme.warn),
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.act_and_advance(cx, Self::toggle_flag_selected)
                    })),
                )
                .child(
                    fl_icon_button(
                        "act-unread",
                        if thread.unread {
                            Icon::MailOpen
                        } else {
                            Icon::MailUnread
                        },
                        if thread.unread {
                            "Mark read"
                        } else {
                            "Mark unread"
                        },
                        self.hint(Command::ToggleUnread),
                        ButtonVariant::Ghost,
                        None,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_unread_selected(cx))),
                )
                .children(self.render_snooze_button(&thread.id, theme, cx));
        }

        // A phone has the menu in its top bar, which stays put while this scrolls away.
        if !mobile && let Some(message_id) = latest_message_id {
            let target = ContextTarget::MessageMenu(message_id);
            icon_group = icon_group.child(
                fl_icon_button_untipped("act-more", Icon::More, ButtonVariant::Ghost, None, theme)
                    .when(more_menu_open, |b| b.bg(theme.selected))
                    .when(!more_menu_open, |b| b.tooltip(fl_tooltip("More actions", None, theme)))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        this.open_context_menu(ev.position(), target.clone(), cx);
                    })),
            );
        }
        if !mobile {
            action_bar = action_bar.child(icon_group);
        }

        let reader_pad_x = if mobile { 12.0 } else { READER_PAD_X };
        let header_panel = fl_panel(theme, false, false)
            .p(px(if mobile { 14.0 } else { 20.0 }))
            .flex()
            .flex_col()
            .gap(px(if mobile { 10.0 } else { 12.0 }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .child(fl_chip(account_label, true, theme).min_w_0().overflow_hidden()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_color(theme.mute)
                                    .text_size(theme.sz(12.0))
                                    .child(format!(
                                        "{} message{}",
                                        thread.messages.len(),
                                        if thread.messages.len() == 1 { "" } else { "s" }
                                    )),
                            )
                            .when(!mobile, |row| {
                                row.child(
                                    fl_icon_button(
                                        "act-close-thread",
                                        Icon::Close,
                                        "Close",
                                        self.hint(Command::Close),
                                        ButtonVariant::Ghost,
                                        None,
                                        theme,
                                    )
                                    .w(theme.target(32.0))
                                    .h(theme.target(32.0))
                                    .my(px(-4.0))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.close_selected_thread(cx)),
                                    ),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .text_color(theme.ink)
                    .text_size(theme.sz(if mobile { 18.0 } else { 22.0 }))
                    .line_height(theme.sz(if mobile { 24.0 } else { 28.0 }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(thread.subject.clone()),
            )
            .child(action_bar);

        let mut thread_scroll = div()
            .id("reader-scroll")
            .px(px(reader_pad_x))
            .pt(px(8.0))
            .pb(px(16.0))
            .flex()
            .flex_col();
        let mut child_ix = 0usize;
        let mut spans: Vec<ReaderSpan> = Vec::new();
        // On a phone the subject and the replies scroll away with the conversation,
        // leaving the message the room; the top bar keeps the actions in reach.
        let mut header_panel = Some(header_panel);
        if mobile && let Some(panel) = header_panel.take() {
            thread_scroll = thread_scroll.child(div().pt(px(4.0)).pb(px(6.0)).child(panel));
            child_ix += 1;
        }

        let blocked_sender = thread
            .messages
            .iter()
            .find(|m| m.has_remote_images && !self.remote_images_allowed(m))
            .map(|m| m.from.clone());
        if self.config.prefer_html
            && let Some(sender) = blocked_sender
        {
            let sender_email = sender.email.clone();
            let notice_actions = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    fl_button(
                        "btn-load-remote-images",
                        "Load images",
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.allow_remote_images_once = true;
                        this.refresh_html_views(cx);
                        this.set_status("Loading remote images for this thread…");
                        cx.notify();
                    })),
                )
                .child(
                    fl_button(
                        "btn-trust-image-sender",
                        format!("Always from {}", sender.display_short()),
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.trust_image_sender(&sender_email, cx);
                    })),
                )
                .into_any_element();

            let title = "Remote tracking images blocked";
            let detail =
                "Inline data/cid images render here; external URLs are withheld for privacy.";
            // Too narrow for the text beside its buttons, they go under it.
            let notice = if self.reader_width >= 800.0 * factor {
                fl_notice(NoticeKind::Info, title, detail, Some(notice_actions), theme)
            } else {
                fl_notice_stacked(NoticeKind::Info, title, detail, notice_actions, theme)
            };
            thread_scroll = thread_scroll.child(div().pb(px(16.0)).child(notice));
            child_ix += 1;
        }

        let collapsible = thread.messages.len() >= 3;
        for (msg_index, msg) in thread.messages.iter().enumerate() {
            let header_child = child_ix;
            child_ix += 1;
            if collapsible && self.collapsed_messages.contains(&msg.id) {
                thread_scroll =
                    thread_scroll.child(self.render_collapsed_message_card(msg, theme, cx));
                spans.push(ReaderSpan {
                    msg_index,
                    header_child,
                    end_child: header_child,
                    expanded: false,
                });
            } else {
                let end_child = child_ix;
                child_ix += 1;
                thread_scroll = thread_scroll
                    .child(self.render_message_header(msg, collapsible, "", theme, cx))
                    .child(self.render_message_body(msg, theme, cx));
                spans.push(ReaderSpan {
                    msg_index,
                    header_child,
                    end_child,
                    expanded: true,
                });
            }
        }

        self.reader_header_children = spans
            .iter()
            .map(|s| (thread.messages[s.msg_index].id.clone(), s.header_child))
            .collect();
        let pinned = pinned_reader_header(&self.reader_scroll, &spans);
        let mut scroll_port =
            fl_yscroll(&self.reader_scroll, theme, "reader-sb", thread_scroll).flex_1();
        if let Some((msg_index, translate)) = pinned {
            let msg = &thread.messages[msg_index];
            scroll_port = scroll_port.child(
                div()
                    .absolute()
                    .top(translate)
                    .left_0()
                    .right(px(SCROLLBAR_SIZE))
                    .pl(px(reader_pad_x))
                    .pr(px(reader_pad_x))
                    .bg(theme.bg)
                    .block_mouse_except_scroll()
                    .child(self.render_message_header(msg, collapsible, "-pin", theme, cx)),
            );
        }

        let reply_focused = self.active_input == ActiveInput::QuickReply;
        let customized_to = self.quick_reply_full.as_ref().filter(|full| !full.to.trim().is_empty()).map(|full| {
            let extra = mail_core::drafts::parse_address_list(&full.cc).len()
                + mail_core::drafts::parse_address_list(&full.bcc).len();
            if extra > 0 {
                format!("{} +{extra}", full.to.trim())
            } else {
                full.to.trim().to_string()
            }
        });
        let reply_to = customized_to.unwrap_or_else(|| {
            thread
                .reply_target(&self.store.self_emails(&thread.account_id))
                .map(|a| a.display_short().to_string())
                .unwrap_or_else(|| thread.latest_sender_short().to_string())
        });
        let reply_line = self
            .quick_reply_draft
            .as_str()
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string();
        let reply_blank = reply_line.is_empty();
        let qr_att_count = self.quick_reply_attachments.len();
        let drop_sig = theme.sig;
        let drop_bg = theme.surf2;
        let composer = if reply_focused {
            let mut panel = fl_panel(theme, false, true)
                .id("quick-reply-panel")
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .cursor_pointer()
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.border_color(drop_sig).bg(drop_bg)
                })
                .on_click(cx.listener(|this, _, _, cx| this.focus_quick_reply(cx)))
                .context_menu(ContextTarget::Input(ActiveInput::QuickReply), cx)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_color(theme.mute)
                                .text_size(theme.sz(13.0))
                                .child("Reply"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_color(theme.mute)
                                        .text_size(theme.sz(11.0))
                                        .child("Drop files to attach"),
                                )
                                .child(
                                    fl_icon_button(
                                        "btn-qr-expand",
                                        Icon::Expand,
                                        "Open in the full composer",
                                        self.hint(Command::ExpandReply),
                                        ButtonVariant::Ghost,
                                        None,
                                        theme,
                                    )
                                    .w(theme.target(32.0))
                                    .h(theme.target(32.0))
                                    .my(px(-4.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_reply_composer(cx);
                                    })),
                                ),
                        ),
                )
                .child(fl_yscroll_max(
                    &self.reply_scroll,
                    theme,
                    "reply-sb",
                    px(140.0),
                    div()
                        .id("quick-reply-body")
                        .min_h(px(64.0))
                        .w_full()
                        .min_w_0()
                        .editor_pointer(ActiveInput::QuickReply, cx)
                        .child(self.quick_reply_draft.render_in(
                            "",
                            true,
                            false,
                            true,
                            14.0,
                            20.0,
                            theme,
                            Some(self.reply_scroll.clone()),
                        )),
                ));

            if qr_att_count > 0 {
                panel = panel.child(self.render_outgoing_attachments(
                    "qr-att",
                    &self.quick_reply_attachments,
                    false,
                    theme,
                    cx,
                ));
            }

            panel = panel.child(
                div()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(theme.line)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child({
                        let line = match self.quick_reply_alias(&thread.id) {
                            Some(from) => format!("to {reply_to} · from {from}"),
                            None => format!("to {reply_to}"),
                        };
                        fl_chip(line, false, theme).min_w_0().overflow_hidden().text_ellipsis()
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                fl_icon_button(
                                    "btn-qr-attach",
                                    Icon::Paperclip,
                                    "Attach file (or drag & drop)",
                                    None,
                                    ButtonVariant::Secondary,
                                    None,
                                    theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.pick_quick_reply_attachments(cx);
                                })),
                            )
                            .child(
                                fl_button_with_icon(
                                    "btn-send-reply",
                                    Icon::Send,
                                    "Send reply",
                                    None,
                                    ButtonVariant::Primary,
                                    theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.send_quick_reply(cx);
                                })),
                            ),
                    ),
            );

            div()
                .id("quick-reply-drop-zone")
                .px(px(16.0))
                .pt(px(8.0))
                .pb(px(14.0))
                .bg(theme.bg)
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    this.attach_paths_to_quick_reply(paths.paths().to_vec(), true, cx);
                }))
                .child(panel)
                .into_any_element()
        } else {
            div()
                .id("quick-reply-collapsed-drop")
                .px(px(16.0))
                .py(px(10.0))
                .bg(theme.bg)
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    this.attach_paths_to_quick_reply(paths.paths().to_vec(), true, cx);
                }))
                .child(
                    div()
                        .id("quick-reply-collapsed")
                        .h(theme.sp(36.0))
                        .w_full()
                        .px(px(12.0))
                        .bg(theme.surf)
                        .border_1()
                        .border_color(theme.line)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .drag_over::<ExternalPaths>(move |style, _, _, _| {
                            style.border_color(drop_sig).bg(drop_bg)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.focus_quick_reply(cx)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(if reply_blank { theme.mute } else { theme.ink })
                                .text_size(theme.sz(13.0))
                                .child(if reply_blank {
                                    if mobile {
                                        format!("Reply to {reply_to}…")
                                    } else {
                                        format!("Reply to {reply_to}… (or drop files)")
                                    }
                                } else {
                                    reply_line
                                }),
                        )
                        .when(qr_att_count > 0, |row| {
                            row.child(
                                fl_chip(
                                    format!(
                                        "{qr_att_count} file{}",
                                        if qr_att_count == 1 { "" } else { "s" }
                                    ),
                                    false,
                                    theme,
                                )
                                .h(px(22.0))
                                .child(fl_icon(Icon::Paperclip, 12.0, theme.mute)),
                            )
                        })
                        .child(
                            fl_icon_button(
                                "btn-qr-expand-collapsed",
                                Icon::Expand,
                                "Open in the full composer",
                                self.hint(Command::ExpandReply),
                                ButtonVariant::Ghost,
                                None,
                                theme,
                            )
                            .w(theme.target(32.0))
                            .h(theme.target(32.0))
                            .my(px(-4.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_reply_composer(cx);
                            })),
                        )
                        .child(
                            fl_icon_button(
                                "btn-qr-attach-collapsed",
                                Icon::Paperclip,
                                "Attach file to reply",
                                None,
                                ButtonVariant::Ghost,
                                None,
                                theme,
                            )
                            .w(theme.target(32.0))
                            .h(theme.target(32.0))
                            .my(px(-4.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.pick_quick_reply_attachments(cx);
                            })),
                        ),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(theme.bg)
            .flex()
            .flex_col()
            .children(self.render_error_banner(ErrorScope::Reader, theme, cx))
            .children(header_panel.map(|panel| {
                div()
                    .flex_shrink_0()
                    .px(px(reader_pad_x))
                    .pt(px(16.0))
                    .pb(px(8.0))
                    .child(panel)
            }))
            .children(self.render_find_bar(theme, cx))
            .child(scroll_port)
            .child(composer)
            .into_any_element()
    }

    fn render_account_form_fields(
        &self,
        theme: &FilamentTheme,
        id_prefix: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let presets = [
            (ProviderKind::Imap, "IMAP / SMTP"),
            (ProviderKind::Gmail, "Gmail (OAuth2)"),
            (ProviderKind::Outlook, "Outlook (OAuth2)"),
        ];

        let mut preset_row = div().flex().flex_row().flex_wrap().gap(px(8.0));
        for (kind, label) in presets {
            let active = self.add_preset == kind;
            preset_row = preset_row.child(
                fl_button(
                    SharedString::from(format!("{id_prefix}-preset-{}", kind.short_tag())),
                    label,
                    None,
                    if active {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.apply_add_preset(kind);
                    cx.notify();
                })),
            );
        }

        let oauth = self.add_preset.oauth_only();
        let name_active = self.active_input == ActiveInput::AddDisplayName;
        let email_active = self.active_input == ActiveInput::AddEmail;
        let secret_active = if oauth {
            self.active_input == ActiveInput::AddClientId
        } else {
            self.active_input == ActiveInput::AddPassword
        };
        let imap_active = self.active_input == ActiveInput::AddImapHost;
        let smtp_active = self.active_input == ActiveInput::AddSmtpHost;

        let mut body = div().flex().flex_col().gap(px(14.0)).when(self.add_editing.is_none(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(div().text_color(theme.mute).text_size(px(13.0)).child("Provider"))
                    .child(preset_row),
            )
        });

        if oauth {
            body = body.child(fl_notice(
                NoticeKind::Info,
                "OAuth2 only",
                format!(
                    "{} signs in with OAuth 2.0 in the browser, temporarily using the desktop client KMail publishes. Leave the client ID blank to use that, or paste your own. The refresh token is stored in the OS keyring; no mailbox password is used.",
                    self.add_preset.display_name()
                ),
                None,
                theme,
            ));
        }
        if self.add_connecting
            && let Some(url) = &self.add_oauth_url
        {
            body = body.child(fl_notice(
                NoticeKind::Info,
                "Waiting for the browser",
                format!(
                    "Approve access, then return here. If the browser did not open, use this URL:\n{url}"
                ),
                None,
                theme,
            ));
        }

        if let Some(reason) = self.config.read_only_reason() {
            body = body.child(fl_notice(
                NoticeKind::Error,
                "Settings file could not be loaded",
                format!("{reason}. Accounts added now work for this session but will not be saved until the file is fixed."),
                None,
                theme,
            ));
        }

        if let Some(err) = &self.add_error {
            body = body.child(fl_notice(
                NoticeKind::Error,
                "Connection failed",
                err.clone(),
                None,
                theme,
            ));
        }

        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(13.0))
                        .child("Your name (optional, shown to recipients)"),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-name-field")))
                        .h(theme.sp(40.0))
                        .px(px(12.0))
                        .bg(theme.bg)
                        .border_1()
                        .fl_field_edge(FieldState::focused(name_active), theme)
                        .flex()
                        .items_center()
                        .editor_pointer(ActiveInput::AddDisplayName, cx)
                        .child(self.add_display_name.render_content(
                            "Ada Lovelace",
                            name_active,
                            false,
                            false,
                            14.0,
                            20.0,
                            theme,
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(div().text_color(theme.mute).text_size(theme.sz(13.0)).child("Email address"))
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-email-field")))
                        .h(theme.sp(40.0))
                        .px(px(12.0))
                        .bg(theme.bg)
                        .border_1()
                        .fl_field_edge(FieldState::focused(email_active), theme)
                        .flex()
                        .items_center()
                        .editor_pointer(ActiveInput::AddEmail, cx)
                        .child(self.add_email.render_content(
                            "you@example.com",
                            email_active,
                            false,
                            false,
                            14.0,
                            20.0,
                            theme,
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(13.0))
                        .child(if oauth {
                            "OAuth client ID (optional — KMail's client if blank)"
                        } else if self.add_editing.is_some() {
                            "New password / app password (blank keeps the saved one)"
                        } else {
                            "Password / App Password (stored in OS keyring)"
                        }),
                )
                .child({
                    let field = div()
                        .id(SharedString::from(format!(
                            "{id_prefix}-{}",
                            if oauth { "client-field" } else { "password-field" }
                        )))
                        .h(theme.sp(40.0))
                        .px(px(12.0))
                        .bg(theme.bg)
                        .border_1()
                        .fl_field_edge(FieldState::focused(secret_active), theme)
                        .flex()
                        .items_center()
                        .editor_pointer(
                            if oauth {
                                ActiveInput::AddClientId
                            } else {
                                ActiveInput::AddPassword
                            },
                            cx,
                        );
                    if oauth {
                        field.child(self.add_client_id.render_content(
                            "Leave blank to use KMail's client",
                            secret_active,
                            false,
                            false,
                            14.0,
                            20.0,
                            theme,
                        ))
                    } else {
                        field.child(self.add_password.render_content(
                            "••••••••••••",
                            secret_active,
                            true,
                            false,
                            14.0,
                            20.0,
                            theme,
                        ))
                    }
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div().text_color(theme.mute).text_size(px(13.0)).child(
                                host_field_label(
                                    "IMAP",
                                    self.add_imap_host.as_str(),
                                    self.add_imap_port,
                                    true,
                                ),
                            ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-imap-field")))
                                .h(theme.sp(40.0))
                                .px(px(12.0))
                                .bg(theme.bg)
                                .border_1()
                                .fl_field_edge(FieldState::focused(imap_active), theme)
                                .flex()
                                .items_center()
                                .editor_pointer(ActiveInput::AddImapHost, cx)
                                .child(self.add_imap_host.render_content(
                                    "imap.example.com",
                                    imap_active,
                                    false,
                                    false,
                                    13.0,
                                    18.0,
                                    theme,
                                )),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div().text_color(theme.mute).text_size(theme.sz(13.0)).child(
                                host_field_label(
                                    "SMTP",
                                    self.add_smtp_host.as_str(),
                                    self.add_smtp_port,
                                    false,
                                ),
                            ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-smtp-field")))
                                .h(theme.sp(40.0))
                                .px(px(12.0))
                                .bg(theme.bg)
                                .border_1()
                                .fl_field_edge(FieldState::focused(smtp_active), theme)
                                .flex()
                                .items_center()
                                .editor_pointer(ActiveInput::AddSmtpHost, cx)
                                .child(self.add_smtp_host.render_content(
                                    "smtp.example.com",
                                    smtp_active,
                                    false,
                                    false,
                                    13.0,
                                    18.0,
                                    theme,
                                )),
                        ),
                ),
        );
        if !oauth {
            let lookup_label = if self.add_lookup_running {
                "Looking up…"
            } else {
                "Look up servers"
            };
            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(
                    fl_button(
                        SharedString::from(format!("{id_prefix}-lookup")),
                        lookup_label,
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.lookup_add_servers(cx))),
                );
            if let Some(note) = &self.add_lookup_note {
                row = row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.mute)
                        .text_size(theme.text(filament_ui::TextStep::Value))
                        .line_height(theme.text_leading(filament_ui::TextStep::Value))
                        .child(note.clone()),
                );
            }
            body = body.child(row);
        }
        body
    }

    fn render_onboarding(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        viewport_h: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let connect_label = if self.add_editing.is_some() {
            if self.add_connecting { "Checking…" } else { "Check & Save" }
        } else if self.add_connecting {
            if self.add_preset.oauth_only() {
                "Waiting for browser…"
            } else {
                "Connecting…"
            }
        } else if self.add_preset.oauth_only() {
            "Sign in & Start"
        } else {
            "Connect & Start"
        };

        let mobile = viewport_w < MOBILE_BREAKPOINT_WIDTH;
        let card_pad = if mobile { 16.0 } else { 24.0 };
        let card = fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 620.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(card_pad))
                    .pt(px(if mobile { 16.0 } else { 22.0 }))
                    .pb(px(if mobile { 8.0 } else { 12.0 }))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.sz(if mobile { 20.0 } else { 24.0 }))
                            .line_height(theme.sz(if mobile { 24.0 } else { 28.0 }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Welcome to Filament Mail"),
                    )
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(if mobile { 13.0 } else { 14.0 }))
                            .line_height(theme.sz(if mobile { 18.0 } else { 20.0 }))
                            .child("A fast, local-first mail client. Connect your first mailbox to sync mail into encrypted keyring + local SQLite FTS5 storage."),
                    ),
            )
            .child(fl_yscroll_max(
                &self.onboard_scroll,
                theme,
                "onboard-sb",
                (viewport_h - px(if mobile { 230.0 } else { 280.0 })).max(px(160.0)),
                div()
                    .id("onboard-form")
                    .px(px(card_pad))
                    .py(px(12.0))
                    .child(self.render_account_form_fields(theme, "onboard", cx)),
            ))
            .child(
                div()
                    .px(px(card_pad))
                    .pt(px(10.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        fl_button(
                            "btn-onboard-demo",
                            "Try Sample Inbox",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.enter_demo_mode(cx))),
                    )
                    .child(
                        fl_button(
                            "btn-onboard-connect",
                            connect_label,
                            None,
                            ButtonVariant::Signal,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.submit_add_account(cx))),
                    ),
            );

        // Transparent: the shell paints the background and the field beneath.
        div()
            .flex_1()
            .w_full()
            .min_h_0()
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
                    .child(card),
            )
            .into_any_element()
    }

    fn render_command_palette(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        viewport_h: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover_bg = theme.hover;
        let pressed_bg = theme.pressed;
        let cmds = self.filtered_palette_commands();
        let mut list = div()
            .id("palette-list")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .py(px(6.0));
        if cmds.is_empty() {
            list = list.child(
                div()
                    .px(px(16.0))
                    .py(px(16.0))
                    .text_color(theme.mute)
                    .text_size(theme.sz(14.0))
                    .child("No matching commands."),
            );
        } else {
            for (idx, cmd) in cmds.iter().enumerate() {
                let selected = idx == self.palette_index;
                let command = cmd.command;
                list = list.child(
                    div()
                        .id(SharedString::from(format!("pal-{idx}")))
                        .h(theme.sp(36.0))
                        .mx(px(6.0))
                        .pl(px(8.0))
                        .pr(px(12.0))
                        .bg(if selected {
                            theme.selected
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .when(!selected, |row| {
                            row.hover(move |s| s.bg(hover_bg))
                                .active(move |s| s.bg(pressed_bg))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.execute_palette_action(command, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .h_full()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .w(px(3.0))
                                        .h(theme.sp(18.0))
                                        .bg(if selected {
                                            theme.sig
                                        } else {
                                            gpui::transparent_black()
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(theme.ink)
                                        .text_size(theme.sz(13.5))
                                        .child(cmd.label),
                                ),
                        )
                        .children(self.hint(cmd.command).map(|key| fl_kbd(key, theme))),
                );
            }
        }

        let palette_card = div()
            .id("palette-card")
            .relative()
            .w(responsive_modal_width(viewport_w, 560.0))
            .bg(theme.surf)
            .border_1()
            .border_color(theme.line)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(theme.sp(46.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(theme.line.opacity(0.45))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(fl_icon(Icon::Search, theme.sf(15.0), theme.mute))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .editor_pointer(ActiveInput::Palette, cx)
                            .child(self.palette_query.render_content(
                                "Type a command…",
                                true,
                                false,
                                false,
                                15.0,
                                20.0,
                                theme,
                            )),
                    )
                    .child(
                        fl_icon_button(
                            "btn-palette-close",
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
            .child(fl_yscroll_max(
                &self.palette_scroll,
                theme,
                "palette-sb",
                (viewport_h - px(200.0)).max(px(120.0)),
                list,
            ));

        palette_card.into_any_element()
    }

    fn render_outgoing_attachments(
        &self,
        id_prefix: &'static str,
        paths: &[PathBuf],
        for_compose: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let total_bytes = total_attachment_bytes(paths);
        let summary = format!(
            "{} attachment{} · {}",
            paths.len(),
            if paths.len() == 1 { "" } else { "s" },
            human_size_bytes(total_bytes)
        );
        let mut col = div().flex().flex_col().gap(px(6.0)).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.text(filament_ui::TextStep::Value))
                        .child(summary),
                )
                .when(total_bytes > ATTACHMENT_WARN_BYTES, |row| {
                    row.child(
                        div()
                            .text_color(theme.warn)
                            .text_size(theme.sz(12.0))
                            .child("Over 25 MB — some mail servers may reject large messages"),
                    )
                }),
        );

        let mut att_chips = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0));
        for (idx, path) in paths.iter().enumerate() {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            let size_label = std::fs::metadata(path)
                .map(|m| human_size_bytes(m.len()))
                .unwrap_or_else(|_| "missing".to_string());
            let tip = format!("Remove {name}");
            att_chips = att_chips.child(
                // A picture shows a thumbnail in place of the paperclip.
                self.outgoing_attachment_chip(
                    SharedString::from(format!("{id_prefix}-rm-{idx}")),
                    path,
                    format!("{name} · {size_label} ×"),
                    theme,
                    cx,
                )
                .tooltip(fl_tooltip(tip, None, theme))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let list = if for_compose {
                        &mut this.compose_attachments
                    } else {
                        &mut this.quick_reply_attachments
                    };
                    if idx < list.len() {
                        list.remove(idx);
                        cx.notify();
                    }
                })),
            );
        }
        col = col.child(att_chips);
        col.into_any_element()
    }

    fn render_add_account_modal(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        viewport_h: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let connect_label = if self.add_connecting {
            if self.add_preset.oauth_only() {
                "Waiting for browser…"
            } else {
                "Connecting…"
            }
        } else if self.add_preset.oauth_only() {
            "Sign in & Save"
        } else {
            "Connect & Save"
        };

        let panel = fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 600.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(16.0))
                    .pb(px(12.0))
                    .border_b_1()
                    .border_color(theme.line.opacity(0.45))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.sz(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if self.add_editing.is_some() {
                                "Edit mail account"
                            } else {
                                "Add mail account"
                            }),
                    )
                    .child(
                        fl_icon_button(
                            "btn-add-account-close",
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
            .child(fl_yscroll_max(
                &self.add_account_scroll,
                theme,
                "add-account-sb",
                dialog_body_max(viewport_h, 112.0, 180.0),
                div()
                    .id("add-account-form")
                    .p(px(20.0))
                    .child(self.render_account_form_fields(theme, "add", cx)),
            ))
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(8.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        fl_button(
                            "btn-add-cancel",
                            "Cancel",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.add_account_open = false;
                            this.active_input = ActiveInput::None;
                            cx.notify();
                        })),
                    )
                    .child(
                        fl_button(
                            "btn-add-submit",
                            connect_label,
                            None,
                            ButtonVariant::Signal,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.submit_add_account(cx))),
                    ),
            );

        panel.into_any_element()
    }

    fn render_settings_modal(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        viewport_h: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mobile = viewport_w < MOBILE_BREAKPOINT_WIDTH;
        // A narrow dialog scrolls its tabs sideways rather than stacking two rows.
        let mut tabs_row = div()
            .id("settings-tabs")
            .px(px(if mobile { 14.0 } else { 20.0 }))
            .border_b_1()
            .border_color(theme.line.opacity(0.45))
            .flex()
            .flex_row()
            .when(mobile, |row| row.overflow_x_scroll())
            .when(!mobile, |row| row.flex_wrap())
            .gap_x(px(if mobile { 14.0 } else { 16.0 }));

        for tab in SettingsTab::ALL {
            let active = self.settings_tab == tab;
            tabs_row = tabs_row.child(
                div()
                    .id(SharedString::from(format!("set-tab-{}", tab.label())))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .py(px(10.0))
                    .border_b_2()
                    .border_color(if active {
                        theme.sig
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if active { theme.ink } else { theme.mute })
                    .text_size(theme.sz(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    // The scrolling row of a narrow dialog would clip a ring drawn outside.
                    .when(mobile, |d| d.fl_focusable_inset(theme))
                    .when(!mobile, |d| d.fl_focusable(theme))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings_tab = tab;
                        this.shortcut_recording = None;
                        cx.notify();
                    }))
                    .child(tab.label()),
            );
        }

        let setting_row_owned = |title: SharedString, desc: SharedString, control: AnyElement| {
            let label = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_color(theme.ink)
                        .text_size(theme.sz(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(12.0))
                        .child(desc),
                );
            if mobile {
                div()
                    .py(px(11.0))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(10.0))
                    .child(label)
                    .child(control)
            } else {
                div()
                    .py(px(11.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .child(label.flex_1().min_w_0())
                    .child(control)
            }
        };
        let setting_row = |title: &'static str, desc: &'static str, control: AnyElement| {
            setting_row_owned(title.into(), desc.into(), control)
        };

        let tab_body: AnyElement = match self.settings_tab {
            SettingsTab::Accounts => {
                let mut col = div().flex().flex_col().gap(px(10.0));
                if let Some(reason) = self.config.read_only_reason() {
                    col = col.child(fl_notice(
                        NoticeKind::Error,
                        "Settings file could not be loaded",
                        format!("{reason}. Running with defaults; changes are not saved until the file is fixed."),
                        None,
                        theme,
                    ));
                }
                if self.demo_mode {
                    col = col.child(fl_notice(
                        NoticeKind::Info,
                        "Sample inbox",
                        "You are viewing sample mail from --demo. Add an account to sync real mail.",
                        None,
                        theme,
                    ));
                }
                if self.config.accounts.is_empty() && !self.demo_mode {
                    col = col.child(fl_notice(
                        NoticeKind::Info,
                        "No accounts configured",
                        "Add an IMAP, Gmail, or Outlook account to sync mail.",
                        None,
                        theme,
                    ));
                } else if !self.config.accounts.is_empty() {
                    for acc in &self.config.accounts {
                        let acc_id = acc.id.clone();
                        let edit_id = acc.id.clone();
                        let status_text = self
                            .store
                            .account_by_id(&acc.id)
                            .map(|a| a.status.label())
                            .unwrap_or("configured");
                        let editing = self.settings_name_edit.as_deref() == Some(acc.id.as_str());
                        let name_line = match acc.sender_name() {
                            Some(name) => format!("Sends as {name} <{}>", acc.email),
                            None => format!("Sends as {} (no name set)", acc.email),
                        };
                        // On a phone the buttons go under the account, not beside it.
                        let row = div()
                            .flex()
                            .when(mobile, |d| d.flex_col())
                            .when(!mobile, |d| d.flex_row().items_center().justify_between())
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_color(theme.ink)
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(format!("{} · {}", acc.label, acc.email)),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.mute)
                                            .text_size(theme.text(filament_ui::TextStep::Value))
                                            .child(format!(
                                                "{}:{} · {} ({})",
                                                acc.imap_host,
                                                acc.imap_port,
                                                acc.smtp_host,
                                                status_text
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.mute)
                                            .text_size(theme.text(filament_ui::TextStep::Value))
                                            .child(name_line),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .child({
                                        let id = acc.id.clone();
                                        fl_button(
                                            SharedString::from(format!("edit-acc-{}", acc.id)),
                                            "Edit account",
                                            None,
                                            ButtonVariant::Ghost,
                                            theme,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_edit_account(id.clone(), cx);
                                        }))
                                    })
                                    .when(!editing, |d| {
                                        d.child(
                                            fl_button(
                                                SharedString::from(format!("edit-name-{}", acc.id)),
                                                "Edit name",
                                                None,
                                                ButtonVariant::Ghost,
                                                theme,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.begin_edit_display_name(edit_id.clone(), cx);
                                            })),
                                        )
                                    })
                                    .child(
                                        fl_button(
                                            SharedString::from(format!("rm-acc-{}", acc.id)),
                                            "Remove",
                                            None,
                                            ButtonVariant::Ghost,
                                            theme,
                                        )
                                        .hover(|s| {
                                            s.bg(theme.danger.opacity(0.12))
                                                .text_color(theme.danger)
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.remove_account(&acc_id, cx);
                                        })),
                                    ),
                            );

                        let mut card = div()
                            .p(px(12.0))
                            .bg(theme.bg)
                            .border_1()
                            .border_color(theme.line)
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(row);

                        if editing {
                            let field_active =
                                self.active_input == ActiveInput::SettingsDisplayName;
                            card = card.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "set-name-field-{}",
                                                acc.id
                                            )))
                                            .flex_1()
                                            .h(theme.sp(34.0))
                                            .px(px(10.0))
                                            .bg(theme.bg)
                                            .border_1()
                                            .fl_field_edge(FieldState::focused(field_active), theme)
                                            .flex()
                                            .items_center()
                                            .editor_pointer(ActiveInput::SettingsDisplayName, cx)
                                            .child(self.settings_name_buffer.render_content(
                                                "Your name (empty = address only)",
                                                field_active,
                                                false,
                                                false,
                                                13.0,
                                                18.0,
                                                theme,
                                            )),
                                    )
                                    .child(
                                        fl_button(
                                            "set-name-save",
                                            "Save",
                                            None,
                                            ButtonVariant::Primary,
                                            theme,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_settings_display_name(cx);
                                        })),
                                    )
                                    .child(
                                        fl_button(
                                            "set-name-cancel",
                                            "Cancel",
                                            None,
                                            ButtonVariant::Ghost,
                                            theme,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_edit_display_name(cx);
                                        })),
                                    ),
                            );
                        }
                        card = card.child(self.render_account_identities(acc, mobile, theme, cx));
                        col = col.child(card);
                    }
                }
                col = col.child(
                    div().pt(px(4.0)).child(
                        fl_button_with_icon(
                            "set-add-acc",
                            Icon::Plus,
                            "Add mail account",
                            None,
                            ButtonVariant::Primary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_add_account(cx))),
                    ),
                );
                col.into_any_element()
            }
            SettingsTab::Appearance => {
                let b_mode = BrailleMode::from_config_str(&self.config.braille_mode);
                let mut braille_btns = div().flex().flex_row().gap(px(6.0));
                for mode in [BrailleMode::Animated, BrailleMode::Static, BrailleMode::Off] {
                    let active = b_mode == mode;
                    braille_btns = braille_btns.child(
                        fl_button(
                            SharedString::from(format!("set-braille-{}", mode.as_config_str())),
                            mode.label(),
                            None,
                            if active {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Secondary
                            },
                            theme,
                        )
                        .h(theme.target(32.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.config.braille_mode = mode.as_config_str().to_string();
                            let _ = this.config.save();
                            this.sync_braille_state(cx);
                            cx.notify();
                        })),
                    );
                }

                let mut theme_btns = div().flex().flex_row().gap(px(6.0));
                for pref in ThemePreference::ALL {
                    let active = self.theme_pref == pref;
                    let variant = if active {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    };
                    let id = SharedString::from(format!("set-theme-{}", pref.as_config_str()));
                    let btn = match pref {
                        ThemePreference::System => {
                            fl_button(id, pref.label(), None, variant, theme)
                        }
                        ThemePreference::Light => fl_button_with_icon(
                            id,
                            Icon::Sun,
                            pref.label(),
                            None,
                            variant,
                            theme,
                        ),
                        ThemePreference::Dark => fl_button_with_icon(
                            id,
                            Icon::Moon,
                            pref.label(),
                            None,
                            variant,
                            theme,
                        ),
                    };
                    theme_btns = theme_btns.child(
                        btn.h(theme.target(32.0)).on_click(cx.listener(move |this, _, _, cx| {
                            this.set_theme_preference(pref, cx);
                        })),
                    );
                }

                let zoom_pct = self.zoom_percent;
                let zoom_btns = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        fl_button("set-zoom-out", "−", None, ButtonVariant::Secondary, theme)
                            .h(theme.target(32.0))
                            .fl_disabled(zoom_pct <= MIN_ZOOM_PERCENT)
                            .tooltip(fl_tooltip(
                                "Decrease text size",
                                self.hint(Command::ZoomOut),
                                theme,
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_zoom(-(ZOOM_STEP_PERCENT as i16), cx);
                            })),
                    )
                    .child(
                        fl_button(
                            "set-zoom-reset",
                            format!("{zoom_pct}%"),
                            None,
                            ButtonVariant::Ghost,
                            theme,
                        )
                        .h(theme.target(32.0))
                        .tooltip(fl_tooltip(
                            "Reset text size",
                            self.hint(Command::ZoomReset),
                            theme,
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_zoom_percent(DEFAULT_ZOOM_PERCENT, cx);
                        })),
                    )
                    .child(
                        fl_button("set-zoom-in", "+", None, ButtonVariant::Secondary, theme)
                            .h(theme.target(32.0))
                            .fl_disabled(zoom_pct >= MAX_ZOOM_PERCENT)
                            .tooltip(fl_tooltip(
                                "Increase text size",
                                self.hint(Command::ZoomIn),
                                theme,
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_zoom(ZOOM_STEP_PERCENT as i16, cx);
                            })),
                    );

                div()
                    .flex()
                    .flex_col()
                    .child(setting_row(
                        "Theme",
                        "Follow system appearance, or lock Light or Dark.",
                        theme_btns.into_any_element(),
                    ))
                    .child(setting_row(
                        "Text size",
                        // The phone layout leaves out keyboard shortcuts.
                        if mobile {
                            "Scale interface and message text."
                        } else {
                            "Scale interface and message text (Ctrl+= / Ctrl+- / Ctrl+0)."
                        },
                        zoom_btns.into_any_element(),
                    ))
                    .child(setting_row(
                        "Braille dot field",
                        "Empty-state background dithering mode.",
                        braille_btns.into_any_element(),
                    ))
                    .child(setting_row(
                        "Motion",
                        "Reduced stills the dot field and skips transitions. System follows your desktop.",
                        self.render_motion_setting(theme, cx),
                    ))
                    .child(setting_row(
                        "Message list density",
                        "Comfortable (3-line preview) or compact (2-line).",
                        fl_button(
                            "set-density",
                            if self.config.compact_list {
                                "Compact"
                            } else {
                                "Comfortable"
                            },
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.config.compact_list = !this.config.compact_list;
                            let _ = this.config.save();
                            cx.notify();
                        }))
                        .into_any_element(),
                    ))
                    .child(setting_row(
                        "Clock",
                        "24-hour or 12-hour times. System follows your desktop and locale.",
                        self.render_clock_setting(theme, cx),
                    ))
                    .into_any_element()
            }
            SettingsTab::Reading => div()
                .flex()
                .flex_col()
                .child(setting_row(
                    "Default body renderer",
                    "Render HTML emails natively in-app or force plain-text blocks.",
                    fl_button(
                        "set-prefer-html",
                        if self.config.prefer_html {
                            "Rich HTML"
                        } else {
                            "Plain text"
                        },
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.config.prefer_html = !this.config.prefer_html;
                        let _ = this.config.save();
                        cx.notify();
                    }))
                    .into_any_element(),
                ))
                .child(setting_row(
                    "White background for original colors",
                    "When a message is shown with its original colors on a dark theme, put it on white paper so its dark text stays readable.",
                    fl_button(
                        "set-paper-bg",
                        if self.config.html_paper_bg { "On" } else { "Off" },
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.config.html_paper_bg = !this.config.html_paper_bg;
                        this.html_views.clear();
                        let _ = this.config.save();
                        this.refresh_html_views(cx);
                        cx.notify();
                    }))
                    .into_any_element(),
                ))
                .child({
                    let mut btns = div().flex().flex_row().gap(px(6.0));
                    for (label, secs) in [("Right away", 0i32), ("After 3 s", 3), ("Never", -1)] {
                        let active = self.config.mark_read_delay == secs;
                        btns = btns.child(
                            fl_button(
                                SharedString::from(format!("set-mark-read-{secs}")),
                                label,
                                None,
                                if active { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                                theme,
                            )
                            .h(theme.target(32.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.config.mark_read_delay = secs;
                                let _ = this.config.save();
                                cx.notify();
                            })),
                        );
                    }
                    setting_row(
                        "Mark as read",
                        "When opening a conversation marks it read. With Never, use Mark read yourself.",
                        btns.into_any_element(),
                    )
                })
                .child(setting_row(
                    "Swipe left",
                    "What sliding a conversation in the list to the left does. Archived mail is deleted instead.",
                    self.render_swipe_setting(swipe::SwipeDir::Left, theme, cx),
                ))
                .child(setting_row(
                    "Swipe right",
                    "What sliding a conversation in the list to the right does.",
                    self.render_swipe_setting(swipe::SwipeDir::Right, theme, cx),
                ))
                .children((!self.config.trusted_image_senders.is_empty()).then(|| {
                    setting_row(
                        "Senders whose images always load",
                        "Remote images load without asking in mail from these addresses.",
                        fl_button(
                            "set-forget-image-senders",
                            format!("Forget {}", self.config.trusted_image_senders.len()),
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.config.trusted_image_senders.clear();
                            let _ = this.config.save();
                            this.html_views.clear();
                            this.refresh_html_views(cx);
                            cx.notify();
                        }))
                        .into_any_element(),
                    )
                }))
                .child(setting_row(
                    "Block remote tracking images",
                    "Withhold external http(s) images while allowing inline data/cid graphics.",
                    fl_button(
                        "set-block-remote",
                        if self.config.block_remote_images {
                            "Blocked"
                        } else {
                            "Allowed"
                        },
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.config.block_remote_images = !this.config.block_remote_images;
                        this.html_views.clear();
                        let _ = this.config.save();
                        cx.notify();
                    }))
                    .into_any_element(),
                ))
                .into_any_element(),
            SettingsTab::Writing => {
                let mut delay_btns = div().flex().flex_row().gap(px(6.0));
                for (label, secs) in [("Off", 0u32), ("5 s", 5), ("10 s", 10), ("30 s", 30)] {
                    let active = self.config.undo_send_seconds == secs;
                    delay_btns = delay_btns.child(
                        fl_button(
                            SharedString::from(format!("set-undo-send-{secs}")),
                            label,
                            None,
                            if active { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                            theme,
                        )
                        .h(theme.target(32.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.config.undo_send_seconds = secs;
                            let _ = this.config.save();
                            cx.notify();
                        })),
                    );
                }
                let mut col = div()
                    .flex()
                    .flex_col()
                    .child(setting_row(
                        "Undo send",
                        "Hold a sent message this long, so Undo can bring it back to the composer.",
                        delay_btns.into_any_element(),
                    ))
                    .child(setting_row(
                        "Remind about attachments",
                        "Ask before sending a message that mentions an attachment but has none.",
                        fl_button(
                            "set-remind-attachments",
                            if self.config.remind_attachments { "On" } else { "Off" },
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.config.remind_attachments = !this.config.remind_attachments;
                            let _ = this.config.save();
                            cx.notify();
                        }))
                        .into_any_element(),
                    ));
                for acc in &self.config.accounts {
                    let id = acc.id.clone();
                    let editing = self.signature_edit.as_deref() == Some(acc.id.as_str());
                    let summary = acc
                        .signature_text()
                        .map(|t| t.lines().next().unwrap_or("").to_string())
                        .unwrap_or_else(|| "None".to_string());
                    let mut block = div().flex().flex_col().child(setting_row_owned(
                        format!("Signature · {}", acc.label).into(),
                        format!("Added to new messages, replies and forwards. Now: {summary}").into(),
                        fl_button(
                            SharedString::from(format!("edit-sig-{}", acc.id)),
                            "Edit",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.begin_edit_signature(id.clone(), cx)
                        }))
                        .into_any_element(),
                    ));
                    if editing {
                        let active = self.active_input == ActiveInput::SettingsSignature;
                        block = block.child(
                            div()
                                .pb(px(10.0))
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("set-signature-field")
                                        .min_h(theme.sp(96.0))
                                        .p(px(10.0))
                                        .bg(theme.bg)
                                        .border_1()
                                        .fl_field_edge(FieldState::focused(active), theme)
                                        .editor_pointer(ActiveInput::SettingsSignature, cx)
                                        .child(self.signature_buffer.render_content(
                                            "Signature text",
                                            active,
                                            false,
                                            true,
                                            13.0,
                                            18.0,
                                            theme,
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(
                                            fl_button("set-sig-cancel", "Cancel", None, ButtonVariant::Ghost, theme)
                                                .on_click(cx.listener(|this, _, _, cx| this.cancel_edit_signature(cx))),
                                        )
                                        .child(
                                            // Enter starts a new line in the signature.
                                            fl_button(
                                                "set-sig-save",
                                                "Save",
                                                (!theme.touch).then(|| "Ctrl+Enter".into()),
                                                ButtonVariant::Primary,
                                                theme,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save_signature(cx)
                                            })),
                                        ),
                                ),
                        );
                    }
                    col = col.child(block);
                }
                col.into_any_element()
            }
            SettingsTab::Shortcuts => self.render_shortcut_settings(theme, cx),
            SettingsTab::Desktop => {
                // Background options: Linux desktop only, and not in demo mode.
                let mut background = Vec::new();
                if crate::desktop::available(cx) {
                    let toggle = |id: &'static str, on: bool| {
                        fl_button(id, if on { "On" } else { "Off" }, None, ButtonVariant::Secondary, theme)
                    };
                    let tray_missing = (self.config.close_to_tray || self.config.start_in_tray)
                        && crate::desktop::tray_visible(cx) == Some(false);
                    background.push(setting_row(
                        "New mail notifications",
                        "A desktop notification when mail arrives while the window isn't focused.",
                        toggle("set-notify", self.config.notify_new_mail)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.notify_new_mail = !this.config.notify_new_mail;
                                this.background_settings_changed(false, cx);
                            }))
                            .into_any_element(),
                    ));
                    background.push(setting_row(
                        "Notification text",
                        "What a notification shows. Hide it when your screen is shared or visible while locked.",
                        self.render_notification_text_setting(theme, cx),
                    ));
                    background.push(setting_row(
                        "Unread count on the app icon",
                        "Show the number of unread Inbox conversations on the icon in your taskbar or dock, where it supports counts.",
                        toggle("set-badge-unread", self.config.badge_unread)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.badge_unread = !this.config.badge_unread;
                                this.background_settings_changed(false, cx);
                            }))
                            .into_any_element(),
                    ));
                    background.push(setting_row(
                        "Close to tray",
                        if tray_missing {
                            "No tray icon host is running: closing the window leaves the app running \
                             unseen. Open it again from your app launcher."
                        } else {
                            "Closing the window keeps the app in the tray, checking mail and notifying."
                        },
                        toggle("set-close-to-tray", self.config.close_to_tray)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.close_to_tray = !this.config.close_to_tray;
                                let ask = this.config.close_to_tray && crate::desktop::sandboxed();
                                this.background_settings_changed(ask, cx);
                            }))
                            .into_any_element(),
                    ));
                    background.push(setting_row(
                        "Start in tray",
                        "Start with only the tray icon. The window opens from the tray or the app launcher.",
                        toggle("set-start-in-tray", self.config.start_in_tray)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.start_in_tray = !this.config.start_in_tray;
                                this.background_settings_changed(false, cx);
                            }))
                            .into_any_element(),
                    ));
                    background.push(setting_row(
                        "Start at login",
                        if crate::desktop::sandboxed() {
                            "Start when you log in. Your desktop may ask to allow it."
                        } else {
                            "Start when you log in."
                        },
                        toggle("set-start-at-login", self.config.start_at_login)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.start_at_login = !this.config.start_at_login;
                                this.background_settings_changed(true, cx);
                            }))
                            .into_any_element(),
                    ));
                }

                if background.is_empty() {
                    background.push(
                        div()
                            .py(px(8.0))
                            .text_color(theme.mute)
                            .text_size(theme.sz(13.0))
                            .child("Notifications and the tray need a desktop session; they are off here."),
                    );
                }
                div().flex().flex_col().children(background).into_any_element()
            }
            SettingsTab::Sync => {
                let mut limit_btns = div().flex().flex_row().gap(px(6.0));
                for lim in [25usize, 50, 100] {
                    let active = self.config.initial_sync_limit == lim;
                    limit_btns = limit_btns.child(
                        fl_button(
                            SharedString::from(format!("set-lim-{lim}")),
                            format!("{lim}"),
                            None,
                            if active {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Secondary
                            },
                            theme,
                        )
                        .h(theme.target(32.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.config.initial_sync_limit = lim;
                            let _ = this.config.save();
                            cx.notify();
                        })),
                    );
                }
                let db_path_str = MailDb::db_path().display().to_string();
                let cfg_path_str = AppConfig::config_path().display().to_string();

                div()
                    .flex()
                    .flex_col()
                    .child(setting_row(
                        "Initial sync window per folder",
                        "Maximum recent messages pulled on first folder sync.",
                        limit_btns.into_any_element(),
                    ))
                    .child(setting_row(
                        "Cached store",
                        "Messages and FTS5 search index.",
                        fl_chip(
                            format!(
                                "{} threads · {} folders",
                                self.store.threads.len(),
                                self.store.mailboxes.len()
                            ),
                            false,
                            theme,
                        )
                        .into_any_element(),
                    ))
                    .child(
                        div()
                            .pt(px(12.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_color(theme.mute)
                                    .text_size(theme.text(filament_ui::TextStep::Value))
                                    .font_family(filament_ui::FONT_MONO)
                                    .child(format!("Config: {cfg_path_str}")),
                            )
                            .child(
                                div()
                                    .text_color(theme.mute)
                                    .text_size(theme.text(filament_ui::TextStep::Value))
                                    .font_family(filament_ui::FONT_MONO)
                                    .child(format!("Database: {db_path_str}")),
                            ),
                    )
                    .into_any_element()
            }
        };

        let body_h = dialog_body_max(viewport_h, 153.0, 180.0).min(px(520.0));
        let panel = fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 640.0))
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
                            .child("Settings"),
                    )
                    .child(
                        fl_icon_button(
                            "btn-settings-close",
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
            .child(tabs_row)
            // One height for every tab, so switching tabs never resizes the dialog.
            .child(
                fl_yscroll_max(
                    &self.settings_scroll,
                    theme,
                    "settings-sb",
                    body_h,
                    div()
                        .id("settings-body")
                        .p(px(if mobile { 14.0 } else { 20.0 }))
                        .child(tab_body),
                )
                .h(body_h),
            )
            .child(
                div()
                    .px(px(if mobile { 14.0 } else { 20.0 }))
                    .pt(px(8.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .child(
                        fl_button(
                            "btn-settings-done",
                            "Done",
                            None,
                            ButtonVariant::Primary,
                            theme,
                        )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_settings();
                                this.active_input = ActiveInput::None;
                                cx.notify();
                            })),
                    ),
            );

        panel.into_any_element()
    }

    fn render_about_modal(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        viewport_h: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mobile = viewport_w < MOBILE_BREAKPOINT_WIDTH;
        let pad_x = if mobile { 14.0 } else { 20.0 };
        let info_row = |label: &'static str, value: AnyElement| {
            div()
                .py(px(9.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.0))
                .child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(13.0))
                        .child(label),
                )
                .child(value)
        };
        let text_val = |text: &'static str| {
            div()
                .text_color(theme.ink)
                .text_size(theme.sz(13.0))
                .child(text)
                .into_any_element()
        };

        let body = div()
            .id("about-body")
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(pad_x))
                    .pt(px(16.0))
                    .pb(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_color(theme.ink)
                                    .text_size(theme.sz(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Filament Mail"),
                            )
                            .child(fl_chip(
                                format!("v{}", env!("CARGO_PKG_VERSION")),
                                true,
                                theme,
                            )),
                    )
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(13.0))
                            .line_height(theme.sz(18.0))
                            .child("A fast, native email client for Linux. Syncs over IMAP, sends over SMTP, caches mail locally in SQLite, and renders HTML mail natively without a browser engine."),
                    ),
            )
            .child(
                div()
                    .px(px(pad_x))
                    .pb(px(12.0))
                    .flex()
                    .flex_col()
                    .child(info_row("Author", text_val("Loren Burkholder")))
                    .child(info_row("License", text_val("MIT")))
                    .child(info_row(
                        "Website",
                        fl_button_with_icon(
                            "about-link-website",
                            Icon::ExternalLink,
                            "lorendb.dev",
                            None,
                            ButtonVariant::Ghost,
                            theme,
                        )
                        .h(theme.target(32.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_link("https://lorendb.dev", cx);
                        }))
                        .into_any_element(),
                    ))
                    .child(info_row(
                        "Source",
                        fl_button_with_icon(
                            "about-link-source",
                            Icon::ExternalLink,
                            "github.com/LorenDB/filamentmail",
                            None,
                            ButtonVariant::Ghost,
                            theme,
                        )
                        .h(theme.target(32.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_link("https://github.com/LorenDB/filamentmail", cx);
                        }))
                        .into_any_element(),
                    )),
            );

        fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 460.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(pad_x))
                    .pt(px(16.0))
                    .pb(px(12.0))
                    .border_b_1()
                    .border_color(theme.line.opacity(0.45))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.sz(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("About Filament Mail"),
                    )
                    .child(
                        fl_icon_button(
                            "btn-about-close",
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
            .child(fl_yscroll_max(
                &self.about_scroll,
                theme,
                "about-sb",
                dialog_body_max(viewport_h, 64.0, 140.0),
                body,
            ))
            .into_any_element()
    }
}

/// The thread list's last row: scrollback status for the open folder.
fn render_list_footer(
    footer: ListFooter,
    folder_name: &str,
    row_h: f32,
    spinner_frame: usize,
    theme: &FilamentTheme,
    cx: &mut Context<MailApp>,
) -> gpui::Stateful<gpui::Div> {
    let hover_bg = theme.hover;
    let pressed_bg = theme.pressed;
    let row = div()
        .id("thread-list-footer")
        .h(px(row_h))
        .w_full()
        .px(px(16.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .text_size(theme.text(filament_ui::TextStep::Value))
        .text_color(theme.mute);
    let retry = |row: gpui::Stateful<gpui::Div>, cx: &mut Context<MailApp>| {
        row.cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.bg(pressed_bg))
            .on_click(cx.listener(move |this, _, _, cx| this.activate_list_footer(footer, cx)))
    };
    match footer {
        ListFooter::Loading => row
            .child(fl_spinner(spinner_frame, BUTTON_LINE_HEIGHT, theme))
            .child("Loading older messages…"),
        ListFooter::More => retry(row, cx)
            .child(fl_icon(Icon::Sync, ICON_SIZE, theme.mute))
            .child("Load older messages"),
        ListFooter::Failed => retry(row, cx)
            .child("Could not load older messages ·")
            .child(div().text_color(theme.ink).child("Retry")),
        ListFooter::Start => row
            .child(format!("Start of {folder_name}")),
        ListFooter::SearchLoading => row
            .child(fl_spinner(spinner_frame, BUTTON_LINE_HEIGHT, theme))
            .child("Searching the server…"),
        ListFooter::SearchIdle => retry(row, cx)
            .child(fl_icon(Icon::Sync, ICON_SIZE, theme.mute))
            .child(format!("Search {folder_name} on the server")),
        ListFooter::SearchMore => retry(row, cx)
            .child(fl_icon(Icon::Sync, ICON_SIZE, theme.mute))
            .child("Load more matches from the server"),
        ListFooter::SearchFailed => retry(row, cx)
            .child("Server search failed ·")
            .child(div().text_color(theme.ink).child("Retry")),
        ListFooter::SearchDone => row.child("No more matches on the server"),
    }
}

/// The empty thread list's explanation, given its footer state.
fn empty_list_message(footer: Option<ListFooter>) -> &'static str {
    match footer {
        Some(ListFooter::SearchLoading) => "Nothing cached matches. Searching the server…",
        Some(ListFooter::SearchDone) => "No conversations match, here or on the server.",
        Some(ListFooter::SearchFailed) => "Nothing cached matches, and the server search failed.",
        Some(ListFooter::SearchIdle | ListFooter::SearchMore) => "Nothing cached matches yet.",
        _ => "No conversations match the current mailbox or filter.",
    }
}

/// The empty thread list's button for a footer state, if it has one.
fn empty_list_action(footer: ListFooter) -> Option<&'static str> {
    match footer {
        ListFooter::More | ListFooter::Failed => Some("Load messages from the server"),
        ListFooter::Loading => Some("Checking the server…"),
        ListFooter::SearchIdle => Some("Search the server"),
        ListFooter::SearchMore => Some("Load more matches from the server"),
        ListFooter::SearchFailed => Some("Retry the server search"),
        ListFooter::SearchLoading | ListFooter::SearchDone | ListFooter::Start => None,
    }
}

/// Width of the resize border client-side decorations keep around untiled edges.
const RESIZE_INSET: Pixels = px(6.0);

/// Where the app frame (inside the resize border, when there is one) sits in a window
/// of `size` with these decorations. `MailApp::render` lays the frame out with the
/// same insets.
pub(crate) fn app_frame_bounds(size: Size<Pixels>, decorations: Decorations) -> Bounds<Pixels> {
    let zero = px(0.0);
    let (left, top, right, bottom) = match decorations {
        Decorations::Server => (zero, zero, zero, zero),
        Decorations::Client { tiling } => {
            let edge = |tiled: bool| if tiled { zero } else { RESIZE_INSET };
            (
                edge(tiling.left),
                edge(tiling.top),
                edge(tiling.right),
                edge(tiling.bottom),
            )
        }
    };
    Bounds::from_corners(
        point(left, top),
        point(size.width - right, size.height - bottom),
    )
}

fn resize_edge(pos: Point<Pixels>, inset: Pixels, size: Size<Pixels>) -> Option<ResizeEdge> {
    if pos.y < inset && pos.x < inset {
        Some(ResizeEdge::TopLeft)
    } else if pos.y < inset && pos.x > size.width - inset {
        Some(ResizeEdge::TopRight)
    } else if pos.y < inset {
        Some(ResizeEdge::Top)
    } else if pos.y > size.height - inset && pos.x < inset {
        Some(ResizeEdge::BottomLeft)
    } else if pos.y > size.height - inset && pos.x > size.width - inset {
        Some(ResizeEdge::BottomRight)
    } else if pos.y > size.height - inset {
        Some(ResizeEdge::Bottom)
    } else if pos.x < inset {
        Some(ResizeEdge::Left)
    } else if pos.x > size.width - inset {
        Some(ResizeEdge::Right)
    } else {
        None
    }
}

impl Render for MailApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_window_title(window);
        // The empty state's placeholder sets it again if it is still shown.
        self.field_slot.clear();
        self.app_menu_bounds.set(None);
        self.seal_recipient_fields();
        // A text field or an open menu gets the keys only while the window, not a
        // button tabbed to before, has focus. Under a dialog, buttons are out of Tab order.
        if self.active_input != ActiveInput::None || self.context_menu.is_some() {
            filament_ui::fl_focus_root_now(&self.focus_handle, window, cx);
        }
        let inert = filament_ui::fl_inert_scope(self.dialog_open());

        let want_kb = self.active_input != ActiveInput::None;
        if want_kb != self.last_soft_keyboard {
            self.last_soft_keyboard = want_kb;
            sync_soft_keyboard(want_kb);
        }

        let theme = FilamentTheme::from_mode(self.theme_mode).with_scale(self.zoom_scale());
        let bars_dark = theme.mode == ThemeMode::Dark;
        if self.last_system_bars_dark != Some(bars_dark) {
            self.last_system_bars_dark = Some(bars_dark);
            sync_system_bars(bars_dark);
        }
        let visible = self.cached_visible_thread_indices();
        let insets = SafeInsets::current();
        let viewport_size = window.viewport_size();
        let viewport_w = f32::from(viewport_size.width) - insets.left - insets.right;
        let viewport_h = (viewport_size.height - px(insets.top + insets.effective_bottom()))
            .max(px(200.0));
        // The on-screen keyboard is left out, so typing never changes the layout.
        let layout_h = f32::from(viewport_size.height) - insets.top - insets.bottom;
        let layout = panes::resolve_layout(
            PaneLayout::for_size(viewport_w, layout_h, theme.scale),
            &self.pane_state,
            viewport_w,
            theme.scale,
        );
        self.mobile_layout = layout.mobile;
        // Fingers need larger targets than a pointer, and have no keys to press.
        let theme = theme.with_touch(layout.mobile || cfg!(target_os = "android"));
        self.reader_width = if layout.mobile {
            viewport_w
        } else {
            viewport_w - layout.rail_w - layout.list_w
        };
        if self.layout_class != layout.class {
            // A drawer opened in one layout does not carry over to another.
            self.mobile_drawer_open = false;
            self.mobile_drawer_anim.jump_to(0.0);
            self.layout_class = layout.class;
        }
        if layout.mobile && self.compose_open && self.selection_bar_visible() {
            // A phone's composer takes the list's place, and its selection with it.
            self.end_selection(cx);
        }
        let decorations = window.window_decorations();
        let resize_inset = RESIZE_INSET;

        let top_bar: AnyElement = if layout.mobile {
            let shown = if self.outbox_view_active(visible.is_empty()) {
                self.outbox_count()
            } else {
                visible.len()
            };
            self.render_mobile_top_bar(&theme, shown, window, cx)
        } else {
            self.render_top_bar(&theme, layout.compact_top_bar, window, cx)
                .into_any_element()
        };

        let body_area: AnyElement = if let Some(pane) =
            self.render_cache_pane(&theme, viewport_w, layout.mobile, cx)
        {
            pane
        } else if self.show_onboarding {
            self.render_onboarding(&theme, viewport_w, viewport_h, cx)
        } else if layout.mobile && self.compose_open {
            // A phone writes on a page of its own, under the composer's top bar.
            self.render_compose_modal(&theme, viewport_w, viewport_h, cx)
        } else if layout.mobile {
            if self.selected_thread_id.is_some() {
                let reader_slide_x = 28.0 * (1.0 - self.mobile_reader_anim.value().clamp(0.0, 1.0));
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .relative()
                            .left(px(reader_slide_x))
                            .flex_1()
                            .w_full()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(self.render_reading_pane(&theme, true, cx)),
                    )
                    .into_any_element()
            } else {
                let mut list_col = div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(self.render_mobile_filter_bar(&theme, cx));
                if let Some(banner) = self.render_mobile_status_banner(&theme, cx) {
                    list_col = list_col.child(banner);
                }
                list_col
                    .child(self.render_thread_list(&theme, visible.clone(), viewport_w, true, cx))
                    .child(self.render_mobile_fab(&theme, cx))
                    .into_any_element()
            }
        } else {
            let rail_visible = layout.rail_w > 0.0;
            let mut row = div()
                .flex_1()
                .w_full()
                .min_h_0()
                .relative()
                .flex()
                .flex_row();
            if rail_visible {
                row = row.child(self.render_left_rail(&theme, layout.rail_w, cx));
            }
            row = row
                .child(self.render_thread_list(&theme, visible.clone(), layout.list_w, false, cx));
            // Composing takes over the reading pane, where the message or the empty
            // state would be; the rail and list stay beside it.
            row = if self.compose_open {
                row.child(
                    div()
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .bg(theme.bg)
                        .child(self.render_compose_modal(&theme, viewport_w, viewport_h, cx)),
                )
            } else {
                row.child(self.render_reading_pane(&theme, false, cx))
            };
            // The dividers come last so they paint over the panes' borders.
            if rail_visible {
                row = row.child(self.render_pane_divider(
                    Pane::Rail,
                    layout.rail_w,
                    layout.rail_w,
                    &theme,
                    cx,
                ));
            }
            row = row.child(self.render_pane_divider(
                Pane::List,
                layout.rail_w + layout.list_w,
                layout.list_w,
                &theme,
                cx,
            ));
            // With two panes the folder rail slides over the list as a drawer.
            if layout.class == LayoutClass::Medium
                && self.mobile_drawer_visible()
                && !self.show_onboarding
            {
                row = row.child(self.render_rail_drawer(&theme, viewport_w, cx));
            }
            row.into_any_element()
        };

        let mut app_frame = div()
            .id("filament-mail-root")
            .font_family(FONT_SANS)
            .fl_focus_root(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_text_drag_up))
            .size_full()
            .relative()
            // No background: `AppShell` paints it at `app_frame_bounds`, under the field.
            .text_color(theme.ink)
            .flex()
            .flex_col()
            .when(insets.top > 0.0, |d| {
                d.child(div().w_full().h(px(insets.top)).flex_shrink_0().bg(theme.surf))
            })
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .relative()
                    .when(insets.left > 0.0, |d| d.pl(px(insets.left)))
                    .when(insets.right > 0.0, |d| d.pr(px(insets.right)))
                    .flex()
                    .flex_col()
                    .child(top_bar)
                    .children(self.render_account_problem_banner(
                        &theme,
                        layout.mobile,
                        viewport_w,
                        layout_h,
                        cx,
                    ))
                    .children(self.render_error_banner(ErrorScope::App, &theme, cx))
                    .child(body_area)
                    .when(layout.mobile && self.mobile_drawer_visible() && !self.show_onboarding, |d| {
                        d.child(self.render_mobile_drawer(&theme, viewport_w, cx))
                    }),
            )
            .when(insets.effective_bottom() > 0.0, |d| {
                d.child(
                    div()
                        .w_full()
                        .h(px(insets.effective_bottom()))
                        .flex_shrink_0()
                        .bg(theme.bg),
                )
            });

        drop(inert);
        let dialog = if self.send_check.is_some() {
            Some(("send-check", false, self.render_send_check(&theme, viewport_w, cx)))
        } else if self.later.picker.is_some() {
            Some(("pick-time", false, self.render_time_picker(&theme, viewport_w, cx)))
        } else if self.outbox.confirm_delete.is_some() {
            Some((
                "outbox-delete",
                false,
                self.render_outbox_delete_confirm(&theme, viewport_w, cx),
            ))
        } else if self.quit_prompt {
            Some(("confirm-quit", false, self.render_quit_confirm(&theme, viewport_w, cx)))
        } else if self.pending_permanent_delete.is_some() {
            Some(("confirm-delete", false, self.render_delete_confirm(&theme, viewport_w, cx)))
        } else if self.pending_purge.is_some() {
            Some(("confirm-purge", false, self.render_purge_confirm(&theme, viewport_w, cx)))
        } else if self.move_dialog.is_some() {
            Some((
                "move",
                false,
                self.render_move_dialog(&theme, viewport_w, viewport_h, cx),
            ))
        } else if self.palette_open {
            Some((
                "palette",
                true,
                self.render_command_palette(&theme, viewport_w, viewport_h, cx),
            ))
        } else if self.folder_dialog.is_some() {
            Some((
                "folder",
                false,
                self.render_folder_dialog(&theme, viewport_w, cx),
            ))
        } else if self.source_view.is_some() {
            Some((
                "source",
                false,
                self.render_source_view(&theme, viewport_w, viewport_h, cx),
            ))
        } else if self.unsubscribe_dialog.is_some() {
            Some((
                "unsubscribe",
                false,
                self.render_unsubscribe_dialog(&theme, viewport_w, cx),
            ))
        } else if self.add_account_open {
            Some((
                "add-account",
                false,
                self.render_add_account_modal(&theme, viewport_w, viewport_h, cx),
            ))
        } else if self.settings_open {
            Some((
                "settings",
                false,
                self.render_settings_modal(&theme, viewport_w, viewport_h, cx),
            ))
        } else if self.about_open {
            Some((
                "about",
                false,
                self.render_about_modal(&theme, viewport_w, viewport_h, cx),
            ))
        } else {
            None
        };
        // The picture viewer covers the window; a dialog raised meanwhile goes over it
        // (and keeps Tab to itself).
        if self.image_viewer.is_some() {
            let _under_dialog = filament_ui::fl_inert_scope(dialog.is_some());
            app_frame = app_frame.child(self.render_image_viewer(&theme, window, cx));
        }
        if let Some((id, top_aligned, card)) = dialog {
            app_frame =
                app_frame.child(self.render_dialog_layer(id, top_aligned, card, &theme, window, cx));
        }
        if let Some(error) = self.render_dialog_error(&theme, cx) {
            app_frame = app_frame.child(error);
        }
        if let Some(menu) = self.render_context_menu(&theme, cx) {
            app_frame = app_frame.child(menu);
        }
        let text_drag_app = cx.entity().downgrade();
        // Composed text (input methods) goes to the focused field through the window's
        // input handler, which exists only while a field has focus.
        let ime_entity = (self.active_input != ActiveInput::None).then(|| cx.entity());
        let ime_focus = self.focus_handle.clone();
        app_frame = app_frame.child(
            canvas(
                |bounds, _, _| bounds,
                move |bounds, _, window, cx| {
                    Self::install_text_drag_listeners(window, text_drag_app);
                    if let Some(entity) = ime_entity {
                        window.handle_input(
                            &ime_focus,
                            gpui::ElementInputHandler::new(bounds, entity),
                            cx,
                        );
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .w(px(0.0))
            .h(px(0.0)),
        );
        self.expire_toasts();
        self.schedule_toast_expiry(cx);
        if let Some(toasts) = self.render_toasts(&theme, layout.mobile, cx) {
            app_frame = app_frame.child(toasts);
        }
        if let Some(link) = self.hovered_link.as_ref().filter(|_| !layout.mobile && !self.dialog_open()) {
            // Where the link goes, like a browser's status bar.
            app_frame = app_frame.child(
                div()
                    .id("link-hover")
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .max_w(px(640.0))
                    .px(px(10.0))
                    .py(px(4.0))
                    .bg(theme.surf2)
                    .border_t_1()
                    .border_r_1()
                    .border_color(theme.line2)
                    .text_color(theme.ink)
                    .text_size(theme.sz(12.0))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(link.clone()),
            );
        }

        match decorations {
            Decorations::Server => app_frame.on_mouse_move(cx.listener(Self::on_text_drag_move)),
            Decorations::Client { tiling } => {
                window.set_client_inset(resize_inset);

                let app_frame = app_frame
                    .cursor(CursorStyle::Arrow)
                    .on_mouse_move(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // Bubble runs later listeners first, so this still extends a
                    // selection when the root is hovered. Dialogs occlude that
                    // hitbox; the capture listener covers that case.
                    .on_mouse_move(cx.listener(Self::on_text_drag_move))
                    .border_color(theme.line2)
                    .when(!tiling.top, |d| d.border_t_1())
                    .when(!tiling.bottom, |d| d.border_b_1())
                    .when(!tiling.left, |d| d.border_l_1())
                    .when(!tiling.right, |d| d.border_r_1());

                div()
                    .id("window-frame-root")
                    .size_full()
                    .bg(gpui::transparent_black())
                    .child(
                        canvas(
                            |_bounds, window, _cx| {
                                window.insert_hitbox(
                                    Bounds::new(
                                        point(px(0.0), px(0.0)),
                                        window.window_bounds().get_bounds().size,
                                    ),
                                    HitboxBehavior::Normal,
                                )
                            },
                            move |_bounds, hitbox, window, _cx| {
                                let mouse = window.mouse_position();
                                let win_size = window.window_bounds().get_bounds().size;
                                if let Some(edge) = resize_edge(mouse, resize_inset, win_size) {
                                    window.set_cursor_style(
                                        match edge {
                                            ResizeEdge::Top | ResizeEdge::Bottom => {
                                                CursorStyle::ResizeUpDown
                                            }
                                            ResizeEdge::Left | ResizeEdge::Right => {
                                                CursorStyle::ResizeLeftRight
                                            }
                                            ResizeEdge::TopLeft | ResizeEdge::BottomRight => {
                                                CursorStyle::ResizeUpLeftDownRight
                                            }
                                            ResizeEdge::TopRight | ResizeEdge::BottomLeft => {
                                                CursorStyle::ResizeUpRightDownLeft
                                            }
                                        },
                                        &hitbox,
                                    );
                                }
                            },
                        )
                        .size_full()
                        .absolute(),
                    )
                    .when(!tiling.top, |d| d.pt(resize_inset))
                    .when(!tiling.bottom, |d| d.pb(resize_inset))
                    .when(!tiling.left, |d| d.pl(resize_inset))
                    .when(!tiling.right, |d| d.pr(resize_inset))
                    .on_mouse_move(|_, window, _| window.refresh())
                    .on_mouse_down(MouseButton::Left, move |e, window, _| {
                        let win_size = window.window_bounds().get_bounds().size;
                        if let Some(edge) = resize_edge(e.position, resize_inset, win_size) {
                            window.start_window_resize(edge);
                        }
                    })
                    .child(app_frame)
            }
        }
    }
}

/// Pointer behavior shared by every text field: I-beam, click-to-place,
/// drag selection, and middle-button primary paste.
trait EditorPointer: InteractiveElement + Styled + Sized {
    fn editor_pointer(self, input: ActiveInput, cx: &mut Context<MailApp>) -> Self;
}

impl<T> EditorPointer for T
where
    T: InteractiveElement + Styled,
{
    fn editor_pointer(mut self, input: ActiveInput, cx: &mut Context<MailApp>) -> Self {
        self = self.cursor(CursorStyle::IBeam);
        self = self.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.editor_mouse_down(input, ev, cx);
            }),
        );
        self.on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.editor_mouse_down(input, ev, cx);
            }),
        )
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    #[test]
    fn shift_tab_walks_the_fields_backwards_and_wraps() {
        use ActiveInput::*;
        let order = [ComposeTo, ComposeSubject, ComposeBody];
        assert_eq!(step_in_order(&order, ComposeTo, true), ComposeSubject);
        assert_eq!(step_in_order(&order, ComposeBody, true), ComposeTo);
        assert_eq!(step_in_order(&order, ComposeSubject, false), ComposeTo);
        assert_eq!(step_in_order(&order, ComposeTo, false), ComposeBody);
        assert_eq!(step_in_order(&order, AddEmail, false), ComposeBody);
    }

    #[test]
    fn compose_needs_a_recipient_then_valid_addresses_then_a_body() {
        let err = validate_compose("", "", "", "hi", false).unwrap_err();
        assert_eq!(err.field, Some(ComposeField::To));

        let err = validate_compose("not-an-address", "", "", "hi", false).unwrap_err();
        assert_eq!(err.field, Some(ComposeField::To));
        assert!(err.message.contains("not-an-address"), "{}", err.message);

        let err = validate_compose("a@example.com", "x, y", "", "hi", false).unwrap_err();
        assert_eq!(err.field, Some(ComposeField::Cc));
        assert!(err.message.contains("and 1 more"), "{}", err.message);

        let err = validate_compose("a@example.com", "", "", "  \n", false).unwrap_err();
        assert_eq!(err.field, Some(ComposeField::Body));

        // Attachments satisfy the body requirement even when no text is written.
        assert!(validate_compose("a@example.com", "", "", "  \n", true).is_ok());

        let to = "Sam Ortiz <sam@example.com>, b@example.com";
        assert!(validate_compose(to, "", "", "hi", false).is_ok());
    }

    #[test]
    fn panes_narrow_before_the_reading_pane_gets_too_small() {
        let wide = PaneLayout::for_width(1360.0);
        assert_eq!((wide.rail_w, wide.list_w, wide.compact_top_bar), (240.0, 370.0, false));

        // The narrowest three-pane window still leaves the reader room.
        let three = PaneLayout::for_width(panes::WIDE_LAYOUT_WIDTH);
        assert_eq!(three.class, LayoutClass::Wide);
        let reading = panes::WIDE_LAYOUT_WIDTH - three.rail_w - three.list_w;
        assert!(reading >= 360.0, "reading pane {reading}px");

        // Narrower, the rail goes into a drawer and the list and reader share the width.
        let two = PaneLayout::for_width(MOBILE_BREAKPOINT_WIDTH);
        assert_eq!((two.class, two.rail_w), (LayoutClass::Medium, 0.0));
        assert!(two.compact_top_bar);
        assert!(!two.mobile);

        let phone = PaneLayout::for_width(412.0);
        assert!(phone.mobile);
        assert!(phone.compact_top_bar);

        // The smallest window gets the phone layout, upright or on its side.
        let (w, h) = MIN_WINDOW_SIZE;
        assert!(PaneLayout::for_size(w, h, 1.0).mobile);
        assert!(PaneLayout::for_size(h.max(MOBILE_BREAKPOINT_WIDTH), h, 1.0).mobile);
    }

    #[test]
    fn last_synced_reads_as_a_relative_age() {
        use std::time::{Duration, SystemTime};
        let ago = |secs: u64| Some(SystemTime::now() - Duration::from_secs(secs));
        assert_eq!(last_synced_label(None), "Not synced yet");
        assert_eq!(last_synced_label(ago(5)), "Last synced just now");
        assert_eq!(last_synced_label(ago(60)), "Last synced 1 minute ago");
        assert_eq!(last_synced_label(ago(5 * 60)), "Last synced 5 minutes ago");
        assert_eq!(last_synced_label(ago(3 * 3600 + 20)), "Last synced 3 hours ago");
        assert_eq!(last_synced_label(ago(2 * 86_400)), "Last synced 2 days ago");
    }

    #[test]
    fn attachment_path_helpers_dedupe_and_reject_non_files() {
        let dir = std::env::temp_dir().join(format!("filament-att-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("notes.txt");
        let f2 = dir.join("photo.png");
        let sub = dir.join("subfolder");
        std::fs::write(&f1, b"hello").unwrap();
        std::fs::write(&f2, b"png").unwrap();
        std::fs::create_dir_all(&sub).unwrap();

        let missing = dir.join("outside-the-sandbox.pdf");
        let mut list = Vec::new();
        let result = add_attachment_paths(
            &mut list,
            vec![f1.clone(), f1.clone(), sub.clone(), missing.clone(), f2.clone()],
        );
        assert_eq!(
            (result.added, result.duplicates, result.folders, result.unreadable),
            (2, 1, 1, 1)
        );
        assert_eq!(result.first_added.as_deref(), Some("notes.txt"));
        assert_eq!(list, vec![f1.clone(), f2.clone()]);
        assert!(validate_attachment_paths(&list).is_ok());
        assert_eq!(total_attachment_bytes(&list), 8);

        let (summary, is_err) = summarize_added_attachments(result, false).unwrap();
        assert!(!is_err);
        assert_eq!(summary, "Attached 2 files (skipped 1 folder and 1 unreadable file)");

        // A path the app cannot see is not reported as a folder.
        let only_missing = add_attachment_paths(&mut list, vec![missing.clone()]);
        let (summary, is_err) = summarize_added_attachments(only_missing, true).unwrap();
        assert!(is_err);
        assert!(summary.contains("\u{201c}outside-the-sandbox.pdf\u{201d}"), "{summary}");
        assert!(summary.contains("sandbox"), "{summary}");
        assert!(!summary.to_lowercase().contains("folder"), "{summary}");

        let only_folder = add_attachment_paths(&mut list, vec![sub.clone()]);
        let (summary, is_err) = summarize_added_attachments(only_folder, false).unwrap();
        assert!(is_err);
        assert!(summary.starts_with("Folders cannot be attached"), "{summary}");

        assert!(validate_attachment_paths(&[sub]).is_err());
        assert!(validate_attachment_paths(&[dir.join("missing.pdf")]).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
