use crate::document::{
    DiskOutcome, DiskRead, DiskState, DocId, Document, SaveStatus, cycle, neighbor_after_close,
    read_disk, read_markdown_file,
};
use crate::watcher::FsWatcher;
use crate::workspace::{
    FolderScan, change_affects_folder, disambiguators, normalize_path, scan_folder,
};
use filament_ui::{
    BrailleField, BrailleMask, BraillePattern, ButtonVariant, DEFAULT_ZOOM_PERCENT, DRAG_TICK,
    DragEnd, FONT_MONO, FONT_SANS, FilamentTheme, ICON_SIZE, Icon, InputKeyOutcome,
    MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT, MarkdownFormat, MenuItem, RenderOptions, SelectUnit,
    StatusKind, TextBuffer, ThemeMode, ThemePreference, ZOOM_STEP_PERCENT, canonical_key,
    clamp_zoom_percent, csd_edge_insets, fl_button, fl_button_with_icon, fl_chip, fl_icon,
    fl_icon_button, fl_icon_button_untipped, fl_kbd, fl_menu, fl_panel, fl_square_button,
    fl_status_square, fl_tooltip, fl_window_controls, fl_window_resize_frame, fl_yscroll_overlay,
    menu_first_selectable, menu_step,
};
use filament_ui::{FieldState, FlControl, FlField, FlFocusRoot};
use futures::StreamExt;
use gpui::{
    AnyElement, AnyWindowHandle, Bounds, Context, CursorStyle, Decorations, DispatchPhase, Div,
    Entity, EntityInputHandler, ExternalPaths, FocusHandle, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, ScrollHandle,
    SharedString, Task, UTF16Selection, Window, WindowAppearance, WindowBounds, WindowControlArea,
    canvas, div, prelude::*, px, size,
};
use md_core::{
    EditorConfig, FindOptions, FrontmatterBlock, FrontmatterValue, SpellChecker, WELCOME_MARKDOWN,
    default_hugo_frontmatter, detect_hugo_site, escape_regex, files::write_atomic,
    find_matches_with, line_col_at, replace_all, replace_one, serialize_frontmatter,
    spell::save_personal_word,
};
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod export;
mod file_ops;
mod find_in_files;
mod find_refresh;
mod links;
mod paste_image;
mod quick_open;
mod session;

use file_ops::TreeTarget;

pub const MIN_WINDOW_SIZE: (f32, f32) = (640.0, 440.0);
/// Height of a row in the sidebar's open-documents list: tall enough for a
/// finger on its close button.
const OPEN_DOC_ROW_HEIGHT: f32 = 32.0;
/// The current local time as Hugo writes it: RFC 3339 to the second with the
/// UTC offset, e.g. `2026-12-02T09:30:00-05:00`.
/// The theme choice after `pref` when the title-bar button is pressed.
fn next_theme_preference(pref: ThemePreference) -> ThemePreference {
    match pref {
        ThemePreference::System => ThemePreference::Light,
        ThemePreference::Light => ThemePreference::Dark,
        ThemePreference::Dark => ThemePreference::System,
    }
}

/// "System (Dark)" or "Light": the theme choice, with what System is now.
fn theme_label(pref: ThemePreference, mode: ThemeMode) -> String {
    match pref {
        ThemePreference::System => format!("System ({})", mode.label()),
        _ => pref.label().to_string(),
    }
}

/// A small monitor outline: the title-bar glyph for following the system theme.
fn system_theme_glyph(theme: &FilamentTheme) -> AnyElement {
    let size = theme.sf(ICON_SIZE);
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(1.0))
        .child(
            div()
                .w(px(size * 0.9))
                .h(px(size * 0.62))
                .border_1()
                .border_color(theme.mute),
        )
        .child(div().w(px(size * 0.4)).h(px(1.5)).bg(theme.mute))
        .into_any_element()
}

fn theme_notice(pref: ThemePreference, mode: ThemeMode) -> String {
    format!("Theme: {}", theme_label(pref, mode))
}

fn hugo_now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn initial_window_bounds(config: &EditorConfig, cx: &gpui::App) -> WindowBounds {
    let w = config.window_width.unwrap_or(1160.0).max(MIN_WINDOW_SIZE.0);
    let h = config.window_height.unwrap_or(780.0).max(MIN_WINDOW_SIZE.1);
    let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
    if config.window_maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveInput {
    Editor,
    Find,
    Replace,
    Palette,
    FrontmatterField(usize),
    /// Go to file, Find in files, or a file name (`app/file_ops.rs`).
    Panel(file_ops::PanelInput),
}

/// The search options the find bar toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FindToggle {
    Case,
    WholeWord,
    Regex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteAction {
    NewFile,
    OpenFile,
    OpenFolder,
    Save,
    SaveAs,
    Print,
    ExportPdf,
    ExportHtml(md_core::ExportImages),
    CloseDocument,
    NextDocument,
    PreviousDocument,
    ToggleSidebar,
    ToggleFrontmatterPane,
    ToggleFrontmatterCollapse,
    ToggleFocusMode,
    ToggleFind,
    ToggleReplace,
    ToggleTheme,
    SetTheme(ThemePreference),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    FormatBold,
    FormatItalic,
    FormatCode,
    FormatStrike,
    FormatLink,
    Heading1,
    Heading2,
    Heading3,
    BulletList,
    NumberedList,
    Checklist,
    Quote,
    ToggleTask,
    OpenLink,
    ToggleSpellCheck,
    SpellingSuggestions,
    NextMisspelling,
    PreviousMisspelling,
    Files(file_ops::FilesAction),
}

struct PaletteEntry {
    label: &'static str,
    shortcut: &'static str,
    action: PaletteAction,
}

const PALETTE_ENTRIES: &[PaletteEntry] = &[
    PaletteEntry {
        label: "New document",
        shortcut: "Ctrl+N",
        action: PaletteAction::NewFile,
    },
    PaletteEntry {
        label: "Open file…",
        shortcut: "Ctrl+O",
        action: PaletteAction::OpenFile,
    },
    PaletteEntry {
        label: "Open folder…",
        shortcut: "Ctrl+Shift+O",
        action: PaletteAction::OpenFolder,
    },
    PaletteEntry {
        label: "Go to file…",
        shortcut: "Ctrl+Alt+O",
        action: PaletteAction::Files(file_ops::FilesAction::GoToFile),
    },
    PaletteEntry {
        label: "Find in files…",
        shortcut: "Ctrl+Alt+F",
        action: PaletteAction::Files(file_ops::FilesAction::FindInFiles),
    },
    PaletteEntry {
        label: "New file in this folder…",
        shortcut: "",
        action: PaletteAction::Files(file_ops::FilesAction::NewFile),
    },
    PaletteEntry {
        label: "New folder…",
        shortcut: "",
        action: PaletteAction::Files(file_ops::FilesAction::NewFolder),
    },
    PaletteEntry {
        label: "Rename file…",
        shortcut: "F2",
        action: PaletteAction::Files(file_ops::FilesAction::Rename),
    },
    PaletteEntry {
        label: "Move file to Trash…",
        shortcut: "",
        action: PaletteAction::Files(file_ops::FilesAction::Trash),
    },
    PaletteEntry {
        label: "Reveal file in file manager",
        shortcut: "",
        action: PaletteAction::Files(file_ops::FilesAction::Reveal),
    },
    PaletteEntry {
        label: "Copy file path",
        shortcut: "",
        action: PaletteAction::Files(file_ops::FilesAction::CopyPath),
    },
    PaletteEntry {
        label: "Save",
        shortcut: "Ctrl+S",
        action: PaletteAction::Save,
    },
    PaletteEntry {
        label: "Save as…",
        shortcut: "Ctrl+Shift+S",
        action: PaletteAction::SaveAs,
    },
    PaletteEntry {
        label: "Print…",
        shortcut: "Ctrl+P",
        action: PaletteAction::Print,
    },
    PaletteEntry {
        label: "Export as PDF…",
        shortcut: "",
        action: PaletteAction::ExportPdf,
    },
    PaletteEntry {
        label: "Export as HTML…",
        shortcut: "",
        action: PaletteAction::ExportHtml(md_core::ExportImages::Embed),
    },
    PaletteEntry {
        label: "Export as HTML with linked images…",
        shortcut: "",
        action: PaletteAction::ExportHtml(md_core::ExportImages::Link),
    },
    PaletteEntry {
        label: "Close document",
        shortcut: "Ctrl+W",
        action: PaletteAction::CloseDocument,
    },
    PaletteEntry {
        label: "Next open document",
        shortcut: "Ctrl+Tab",
        action: PaletteAction::NextDocument,
    },
    PaletteEntry {
        label: "Previous open document",
        shortcut: "Ctrl+Shift+Tab",
        action: PaletteAction::PreviousDocument,
    },
    PaletteEntry {
        label: "Find in document",
        shortcut: "Ctrl+F",
        action: PaletteAction::ToggleFind,
    },
    PaletteEntry {
        label: "Find and replace",
        shortcut: "Ctrl+H",
        action: PaletteAction::ToggleReplace,
    },
    PaletteEntry {
        label: "Toggle sidebar",
        shortcut: "Ctrl+\\",
        action: PaletteAction::ToggleSidebar,
    },
    PaletteEntry {
        label: "Toggle frontmatter pane",
        shortcut: "Ctrl+Shift+M",
        action: PaletteAction::ToggleFrontmatterPane,
    },
    PaletteEntry {
        label: "Collapse / expand frontmatter inline",
        shortcut: "Ctrl+Shift+H",
        action: PaletteAction::ToggleFrontmatterCollapse,
    },
    PaletteEntry {
        label: "Toggle focus mode",
        shortcut: "Ctrl+Shift+F",
        action: PaletteAction::ToggleFocusMode,
    },
    PaletteEntry {
        label: "Cycle theme (System, Light, Dark)",
        shortcut: "Ctrl+Shift+T",
        action: PaletteAction::ToggleTheme,
    },
    PaletteEntry {
        label: "Theme: follow the system",
        shortcut: "",
        action: PaletteAction::SetTheme(ThemePreference::System),
    },
    PaletteEntry {
        label: "Theme: Light",
        shortcut: "",
        action: PaletteAction::SetTheme(ThemePreference::Light),
    },
    PaletteEntry {
        label: "Theme: Dark",
        shortcut: "",
        action: PaletteAction::SetTheme(ThemePreference::Dark),
    },
    PaletteEntry {
        label: "Increase text size",
        shortcut: "Ctrl++",
        action: PaletteAction::ZoomIn,
    },
    PaletteEntry {
        label: "Decrease text size",
        shortcut: "Ctrl+-",
        action: PaletteAction::ZoomOut,
    },
    PaletteEntry {
        label: "Reset text size",
        shortcut: "Ctrl+0",
        action: PaletteAction::ZoomReset,
    },
    PaletteEntry {
        label: "Format: Bold",
        shortcut: "Ctrl+B",
        action: PaletteAction::FormatBold,
    },
    PaletteEntry {
        label: "Format: Italic",
        shortcut: "Ctrl+I",
        action: PaletteAction::FormatItalic,
    },
    PaletteEntry {
        label: "Format: Inline code",
        shortcut: "Ctrl+E",
        action: PaletteAction::FormatCode,
    },
    PaletteEntry {
        label: "Format: Strikethrough",
        shortcut: "Ctrl+Shift+X",
        action: PaletteAction::FormatStrike,
    },
    PaletteEntry {
        label: "Insert link",
        shortcut: "Ctrl+L",
        action: PaletteAction::FormatLink,
    },
    PaletteEntry {
        label: "Heading 1",
        shortcut: "Ctrl+1",
        action: PaletteAction::Heading1,
    },
    PaletteEntry {
        label: "Heading 2",
        shortcut: "Ctrl+2",
        action: PaletteAction::Heading2,
    },
    PaletteEntry {
        label: "Heading 3",
        shortcut: "Ctrl+3",
        action: PaletteAction::Heading3,
    },
    PaletteEntry {
        label: "Bulleted list",
        shortcut: "Ctrl+Shift+8",
        action: PaletteAction::BulletList,
    },
    PaletteEntry {
        label: "Numbered list",
        shortcut: "Ctrl+Shift+7",
        action: PaletteAction::NumberedList,
    },
    PaletteEntry {
        label: "Checklist",
        shortcut: "",
        action: PaletteAction::Checklist,
    },
    PaletteEntry {
        label: "Quote",
        shortcut: "Ctrl+Shift+9",
        action: PaletteAction::Quote,
    },
    PaletteEntry {
        label: "Toggle task checkbox",
        shortcut: "Ctrl+Enter",
        action: PaletteAction::ToggleTask,
    },
    PaletteEntry {
        label: "Open link at caret",
        shortcut: "Ctrl+Enter",
        action: PaletteAction::OpenLink,
    },
    PaletteEntry {
        label: "Toggle spell check",
        shortcut: "",
        action: PaletteAction::ToggleSpellCheck,
    },
    PaletteEntry {
        label: "Spelling suggestions",
        shortcut: "Ctrl+.",
        action: PaletteAction::SpellingSuggestions,
    },
    PaletteEntry {
        label: "Next misspelled word",
        shortcut: "F7",
        action: PaletteAction::NextMisspelling,
    },
    PaletteEntry {
        label: "Previous misspelled word",
        shortcut: "Shift+F7",
        action: PaletteAction::PreviousMisspelling,
    },
];

/// Most suggestions the spelling menu lists.
const SPELL_SUGGESTION_LIMIT: usize = 6;

/// What to do once a document has been written (possibly after a Save As
/// dialog), for saves that are part of closing something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterSave {
    Nothing,
    CloseDoc(DocId),
    CloseWindow,
    /// Put in the images that waited for the document to have a folder.
    InsertImages,
}

/// What an "unsaved changes" prompt is guarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfirmKind {
    CloseDoc(DocId),
    CloseWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfirmChoice {
    Save,
    Discard,
    Cancel,
}

const CONFIRM_CHOICES: [ConfirmChoice; 3] = [
    ConfirmChoice::Save,
    ConfirmChoice::Discard,
    ConfirmChoice::Cancel,
];

struct ConfirmPrompt {
    kind: ConfirmKind,
    selected: usize,
}

/// The editor's right-click menu, or the spelling menu that Ctrl+. and F7
/// open.
struct ContextMenu {
    doc: DocId,
    /// The document offset the menu floats below.
    at: usize,
    /// The misspelled word the spelling rows are for: its byte range in the
    /// document, and its text.
    word: Option<(Range<usize>, String)>,
    items: Vec<MenuItem>,
    /// What each row of `items` does (`None` for separators and labels).
    actions: Vec<Option<MenuAction>>,
    highlighted: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MenuAction {
    ReplaceWord(String),
    /// Accept the word from now on, in every session.
    AddToDictionary,
    /// Accept the word until the app quits.
    IgnoreWord,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    /// Open the link with this target.
    OpenLink(String),
    /// Copy the target of the link.
    CopyLink(String),
}

impl ContextMenu {
    fn new(doc: DocId, at: usize) -> Self {
        Self {
            doc,
            at,
            word: None,
            items: Vec::new(),
            actions: Vec::new(),
            highlighted: None,
        }
    }

    fn push(&mut self, item: MenuItem, action: Option<MenuAction>) {
        self.items.push(item);
        self.actions.push(action);
    }

    fn separator(&mut self) {
        if !self.items.is_empty() {
            self.push(MenuItem::separator(), None);
        }
    }

    /// "Open link" and "Copy link" for a link with `target`, first in the
    /// menu.
    fn with_link(mut self, target: &str) -> Self {
        let mut head = ContextMenu::new(self.doc, self.at);
        head.push(
            MenuItem::new("Open link"),
            Some(MenuAction::OpenLink(target.to_string())),
        );
        head.push(
            MenuItem::new("Copy link"),
            Some(MenuAction::CopyLink(target.to_string())),
        );
        head.items.append(&mut self.items);
        head.actions.append(&mut self.actions);
        if head.items.len() > 2 {
            head.items.insert(2, MenuItem::separator());
            head.actions.insert(2, None);
        }
        head.word = self.word.take();
        head
    }

    /// Rows for a misspelled word: each suggestion (or a disabled "No
    /// suggestions"), a separator, then "Add to dictionary" and "Ignore".
    fn with_spelling(
        mut self,
        range: Range<usize>,
        word: String,
        suggestions: Vec<String>,
    ) -> Self {
        self.separator();
        if suggestions.is_empty() {
            self.push(MenuItem::new("No suggestions").disabled(true), None);
        }
        for s in suggestions {
            self.push(MenuItem::new(s.clone()), Some(MenuAction::ReplaceWord(s)));
        }
        self.separator();
        self.push(
            MenuItem::new("Add to dictionary"),
            Some(MenuAction::AddToDictionary),
        );
        self.push(MenuItem::new("Ignore"), Some(MenuAction::IgnoreWord));
        self.word = Some((range, word));
        self
    }

    /// Undo / Redo, the clipboard actions, and Select All, each enabled only
    /// when it would do something to `buffer`.
    fn with_editing(mut self, buffer: &TextBuffer) -> Self {
        let selected = buffer.selection().is_some();
        let rows = [
            Some(("Undo", "Ctrl+Z", MenuAction::Undo, buffer.can_undo())),
            Some(("Redo", "Ctrl+Shift+Z", MenuAction::Redo, buffer.can_redo())),
            None,
            Some(("Cut", "Ctrl+X", MenuAction::Cut, selected)),
            Some(("Copy", "Ctrl+C", MenuAction::Copy, selected)),
            Some(("Paste", "Ctrl+V", MenuAction::Paste, true)),
            Some(("Delete", "Del", MenuAction::Delete, selected)),
            None,
            Some((
                "Select all",
                "Ctrl+A",
                MenuAction::SelectAll,
                !buffer.is_empty(),
            )),
        ];
        self.separator();
        for row in rows {
            match row {
                None => self.separator(),
                Some((label, kbd, action, enabled)) => self.push(
                    MenuItem::new(label).kbd(kbd).disabled(!enabled),
                    enabled.then_some(action),
                ),
            }
        }
        self
    }

    fn action(&self, idx: usize) -> Option<MenuAction> {
        self.actions.get(idx).cloned().flatten()
    }
}

/// A selection drag in a one-line field. Drags in the editor are the
/// editor's own ([`filament_ui::MarkdownEditor::press`]).
#[derive(Clone)]
struct FieldDrag {
    input: ActiveInput,
    unit: SelectUnit,
    /// What the press selected (a word after a double click), which the
    /// selection always keeps.
    origin: Range<usize>,
}

/// A folder shown in the sidebar tree.
struct FolderRoot {
    path: PathBuf,
    /// Workspace folders are scanned recursively. The implicit folder (the
    /// active file's own folder, shown when no workspace folder is open) is
    /// listed flat, since it may be something as large as a home directory.
    recursive: bool,
    expanded: bool,
    scan: FolderScan,
    scanned: bool,
    scan_generation: u64,
    /// Open the first file once the scan completes (a folder opened into a
    /// window that has nothing else open).
    open_first_after_scan: bool,
}

impl FolderRoot {
    fn new(path: PathBuf, recursive: bool) -> Self {
        Self {
            path,
            recursive,
            expanded: true,
            scan: FolderScan::default(),
            scanned: false,
            scan_generation: 0,
            open_first_after_scan: false,
        }
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

pub struct EditApp {
    focus_handle: FocusHandle,
    /// Escape was just pressed in the editor, so Tab leaves it for the window's
    /// buttons instead of indenting.
    tab_leaves_editor: bool,
    field: Entity<BrailleField>,
    config: EditorConfig,
    theme_pref: ThemePreference,
    theme_mode: ThemeMode,
    /// What the desktop's light/dark setting says now; `theme_pref` System
    /// follows it.
    system_appearance: WindowAppearance,
    /// The title last given to the window, to set it only when it changes.
    window_title: String,
    /// The link Ctrl is held over: underlined, with the pointing hand.
    link_hover: Option<links::LinkHover>,
    zoom_percent: u16,

    /// The document in the editor. Other open documents wait in
    /// `background_docs`, each with its own text, undo history, caret, and
    /// scroll position.
    doc: Document,
    background_docs: Vec<Document>,
    /// Ids of all open documents (including `doc`) in sidebar order.
    doc_order: Vec<DocId>,
    next_doc_id: DocId,

    /// Folders opened into the workspace.
    roots: Vec<FolderRoot>,
    /// The active file's folder, listed when no workspace folder is open.
    implicit_root: Option<FolderRoot>,
    /// Expanded subfolders across all trees (roots track their own state).
    expanded_dirs: HashSet<PathBuf>,
    watcher: FsWatcher,
    window_handle: Option<AnyWindowHandle>,
    confirm: Option<ConfirmPrompt>,
    /// Set once the person agreed to close with unsaved changes.
    closing_window: bool,

    frontmatter_pane_open: bool,
    frontmatter_scroll: ScrollHandle,
    /// Mirrors text/list fields in `editor.doc.frontmatter` by index.
    fm_buffers: Vec<(String, TextBuffer)>,
    sidebar_open: bool,
    focus_mode: bool,
    sidebar_scroll: ScrollHandle,

    active_input: ActiveInput,
    /// A selection drag in a one-line field.
    mouse_drag: Option<FieldDrag>,
    /// Ticks while the mouse drags in the editor, to scroll it when the
    /// pointer is past its top or bottom and to follow wheel scrolling.
    drag_ticker: Option<Task<()>>,

    find_open: bool,
    find_input: TextBuffer,
    find_case_sensitive: bool,
    find_whole_word: bool,
    find_regex: bool,
    /// Whether the replacement row is shown under the find row.
    replace_open: bool,
    replace_input: TextBuffer,
    find_matches: Vec<Range<usize>>,
    find_index: usize,
    /// Why the query cannot be searched for (a bad regular expression).
    find_error: Option<String>,
    /// What the last Replace all did, shown where the match count is until
    /// the search changes.
    find_status: Option<String>,

    palette_open: bool,
    palette_input: TextBuffer,
    palette_selected: usize,
    /// Go to file, while open.
    quick_open: Option<quick_open::QuickOpen>,
    /// The Find in files panel.
    file_search: find_in_files::FileSearch,
    /// The folder tree's menu, name field and Trash question.
    file_ops: file_ops::FileOps,

    /// Loaded on first use, in the background. Kept while spell check is
    /// off, so turning it back on is instant.
    spell: Option<SpellChecker>,
    spell_loading: bool,
    context_menu: Option<ContextMenu>,
    /// A print dialog is open or a print job is being prepared.
    printing: bool,

    status_notice: Option<(String, Instant)>,

    /// Copies of unsaved text and the session (see `session.rs`).
    persistence: session::Persistence,
    /// Pasted and dropped images being written, or waiting for an
    /// untitled document to be saved.
    images: paste_image::ImageState,
    /// A settings save waiting for window resizing to pause.
    config_save: Option<Task<()>>,
}

impl EditApp {
    pub fn new(initial_paths: Vec<PathBuf>, demo_mode: bool, cx: &mut Context<Self>) -> Self {
        let config = EditorConfig::load();
        let theme_pref = ThemePreference::from_config_str(&config.theme);
        let theme_mode = theme_pref.resolve(WindowAppearance::Dark);
        let zoom_percent = clamp_zoom_percent(config.zoom_percent);

        let field = cx
            .new(|cx| BrailleField::new(theme_mode, BraillePattern::Drift, BrailleMask::Edges, cx));

        let initial_text = if demo_mode { WELCOME_MARKDOWN } else { "" };
        let first_doc = Document::untitled(1, 1, initial_text);

        let (watcher, mut fs_events) = FsWatcher::new();
        // Coalesce bursts (a save is often several events) into one pass.
        cx.spawn(async move |this, cx| {
            while fs_events.next().await.is_some() {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                while fs_events.try_recv().is_ok() {}
                if this
                    .update(cx, |this, cx| this.process_fs_changes(cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let mut app = Self {
            focus_handle: cx.focus_handle(),
            tab_leaves_editor: false,
            field,
            sidebar_open: config.sidebar_open,
            focus_mode: config.focus_mode,
            config,
            theme_pref,
            theme_mode,
            system_appearance: WindowAppearance::Dark,
            window_title: String::new(),
            link_hover: None,
            zoom_percent,
            doc_order: vec![first_doc.id],
            doc: first_doc,
            background_docs: Vec::new(),
            next_doc_id: 2,
            roots: Vec::new(),
            implicit_root: None,
            expanded_dirs: HashSet::new(),
            watcher,
            window_handle: None,
            confirm: None,
            closing_window: false,
            frontmatter_pane_open: false,
            frontmatter_scroll: ScrollHandle::new(),
            fm_buffers: Vec::new(),
            sidebar_scroll: ScrollHandle::new(),
            active_input: ActiveInput::Editor,
            mouse_drag: None,
            drag_ticker: None,
            find_open: false,
            find_input: TextBuffer::new(),
            find_case_sensitive: false,
            find_whole_word: false,
            find_regex: false,
            replace_open: false,
            replace_input: TextBuffer::new(),
            find_matches: Vec::new(),
            find_index: 0,
            find_error: None,
            find_status: None,
            palette_open: false,
            palette_input: TextBuffer::new(),
            palette_selected: 0,
            quick_open: None,
            file_search: Default::default(),
            file_ops: Default::default(),
            spell: None,
            spell_loading: false,
            context_menu: None,
            printing: false,
            status_notice: None,
            persistence: Default::default(),
            images: Default::default(),
            config_save: None,
        };
        app.load_spell_checker(cx);
        app.open_at_launch(initial_paths, demo_mode, cx);

        app
    }

    pub fn saved_window_bounds(&self, cx: &gpui::App) -> WindowBounds {
        initial_window_bounds(&self.config, cx)
    }

    pub fn attach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.system_appearance = window.appearance();
        self.theme_mode = self.theme_pref.resolve(self.system_appearance);
        self.sync_field_theme(cx);
        filament_ui::fl_focus_home(&self.focus_handle, window, cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            this.system_appearance = window.appearance();
            if this.theme_pref == ThemePreference::System {
                this.theme_mode = this.theme_pref.resolve(this.system_appearance);
                this.sync_field_theme(cx);
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_bounds(window, |this, window, cx| {
            let maximized = window.is_maximized();
            let mut changed = this.config.window_maximized != maximized;
            this.config.window_maximized = maximized;
            if !maximized {
                let sz = window.bounds().size;
                let w = f32::from(sz.width).round().max(MIN_WINDOW_SIZE.0);
                let h = f32::from(sz.height).round().max(MIN_WINDOW_SIZE.1);
                if this.config.window_width != Some(w) || this.config.window_height != Some(h) {
                    this.config.window_width = Some(w);
                    this.config.window_height = Some(h);
                    changed = true;
                }
            }
            if changed {
                this.schedule_config_save(cx);
            }
        })
        .detach();
        cx.observe_self(|this, cx| this.watch_for_changes(cx))
            .detach();
        // Catch changes the watcher cannot see (network file systems, or
        // folders beyond the OS watch limit) whenever the window comes back.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh_from_disk(cx);
            }
        })
        .detach();
        self.window_handle = Some(window.window_handle());
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_window, cx| {
            weak.update(cx, |this, cx| this.window_close_allowed(cx))
                .unwrap_or(true)
        });
    }

    pub fn braille_field(&self) -> Entity<BrailleField> {
        self.field.clone()
    }

    pub fn theme_mode(&self) -> ThemeMode {
        self.theme_mode
    }

    fn sync_field_theme(&self, cx: &mut Context<Self>) {
        let mode = self.theme_mode;
        self.field.update(cx, |f, cx| {
            if f.set_theme(mode) {
                cx.notify();
            }
        });
    }

    fn zoom_scale(&self) -> f32 {
        self.zoom_percent as f32 / 100.0
    }

    /// The active document has changes that are not on disk.
    fn is_dirty(&self) -> bool {
        self.doc.needs_save()
    }

    fn set_notice(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.status_notice = Some((msg.into(), Instant::now() + Duration::from_secs(3)));
        cx.notify();
    }

    fn active_notice(&self) -> Option<&str> {
        self.status_notice
            .as_ref()
            .filter(|(_, until)| Instant::now() < *until)
            .map(|(s, _)| s.as_str())
    }

    fn persist_config(&mut self) {
        self.config.theme = self.theme_pref.as_config_str().to_string();
        self.config.zoom_percent = self.zoom_percent;
        self.config.sidebar_open = self.sidebar_open;
        self.config.focus_mode = self.focus_mode;
        // An unreadable settings file is left alone; the banner says so.
        if let Err(err) = self.config.save()
            && self.config.load_error().is_none()
        {
            eprintln!("filament-edit: could not save settings: {err}");
        }
    }

    fn after_editor_edit(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.doc.editor.reanalyze();
        self.sync_fm_buffers_from_doc(None);
        if self.find_open {
            self.recompute_find_matches();
        }
        // Find in files searches open documents as they are edited.
        self.refresh_file_search(cx);
        cx.notify();
    }

    /// Re-syncs the right-sidebar `TextBuffer`s from `editor.doc.frontmatter`.
    /// When `skip_idx` is `Some(i)`, that field's buffer is preserved (because
    /// the user is actively typing in it).
    fn sync_fm_buffers_from_doc(&mut self, skip_idx: Option<usize>) {
        let Some(ref fm) = self.doc.editor.doc.frontmatter else {
            self.fm_buffers.clear();
            if matches!(self.active_input, ActiveInput::FrontmatterField(_)) {
                self.active_input = ActiveInput::Editor;
            }
            return;
        };

        let mut next: Vec<(String, TextBuffer)> = Vec::with_capacity(fm.fields.len());
        for (i, field) in fm.fields.iter().enumerate() {
            let desired = match &field.value {
                FrontmatterValue::Text(s) | FrontmatterValue::Date(s) => s.clone(),
                FrontmatterValue::List(items) => items.join(", "),
                FrontmatterValue::Bool(b) => b.to_string(),
            };
            if skip_idx == Some(i)
                && let Some((existing_key, existing_buf)) = self.fm_buffers.get(i)
                && existing_key == &field.key
            {
                let mut buf = TextBuffer::from_text(existing_buf.as_str());
                buf.place_cursor(existing_buf.cursor(), false);
                buf.clear_needs_reveal();
                next.push((field.key.clone(), buf));
                continue;
            }
            if let Some((existing_key, existing_buf)) = self.fm_buffers.get(i)
                && existing_key == &field.key
                && existing_buf.as_str() == desired
            {
                let mut buf = TextBuffer::from_text(existing_buf.as_str());
                buf.place_cursor(existing_buf.cursor(), false);
                buf.clear_needs_reveal();
                next.push((field.key.clone(), buf));
                continue;
            }
            let buf = TextBuffer::from_text(desired);
            buf.clear_needs_reveal();
            next.push((field.key.clone(), buf));
        }
        self.fm_buffers = next;
    }

    /// Replaces the document's frontmatter block with `fm`, serialized, as an
    /// undoable edit. The caller reanalyzes the document.
    fn write_frontmatter(&mut self, fm: &FrontmatterBlock) {
        let serialized = serialize_frontmatter(fm);
        let old_range = fm.byte_range.clone();
        let delta = serialized.len() as isize - old_range.len() as isize;
        let old_cursor = self.doc.editor.buffer.cursor();
        let new_cursor = if old_cursor > old_range.end {
            (old_cursor as isize + delta).max(0) as usize
        } else {
            old_cursor.min(serialized.len())
        };
        self.doc.editor.buffer.replace_range_undoable(
            old_range,
            &serialized,
            new_cursor,
            new_cursor,
        );
    }

    /// Writes a modified field from the right-sidebar pane back into the
    /// document's frontmatter as an undoable edit.
    fn commit_fm_field(&mut self, field_idx: usize, cx: &mut Context<Self>) {
        let Some(mut fm) = self.doc.editor.doc.frontmatter.clone() else {
            return;
        };
        let Some(field) = fm.fields.get_mut(field_idx) else {
            return;
        };
        let Some((_, buf)) = self.fm_buffers.get(field_idx) else {
            return;
        };
        let raw = buf.as_str();
        match &mut field.value {
            FrontmatterValue::Text(s) | FrontmatterValue::Date(s) => *s = raw.to_string(),
            FrontmatterValue::List(items) => {
                *items = raw
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            FrontmatterValue::Bool(b) => {
                *b = raw.trim().eq_ignore_ascii_case("true");
            }
        }
        self.write_frontmatter(&fm);
        self.doc.editor.reanalyze();
        if self.find_open {
            self.recompute_find_matches();
        }
        cx.notify();
    }

    fn toggle_fm_bool(&mut self, field_idx: usize, cx: &mut Context<Self>) {
        let Some(mut fm) = self.doc.editor.doc.frontmatter.clone() else {
            return;
        };
        let Some(field) = fm.fields.get_mut(field_idx) else {
            return;
        };
        if let FrontmatterValue::Bool(ref mut b) = field.value {
            *b = !*b;
        } else {
            return;
        }
        self.write_frontmatter(&fm);
        self.after_editor_edit(cx);
    }

    /// Sets a date field to the current local datetime.
    fn set_fm_date_now(&mut self, field_idx: usize, cx: &mut Context<Self>) {
        let Some(mut fm) = self.doc.editor.doc.frontmatter.clone() else {
            return;
        };
        let Some(field) = fm.fields.get_mut(field_idx) else {
            return;
        };
        if !matches!(field.value, FrontmatterValue::Date(_)) {
            return;
        }
        field.value = FrontmatterValue::Date(hugo_now());
        self.write_frontmatter(&fm);
        self.after_editor_edit(cx);
    }

    fn add_fm_field(&mut self, key: &str, value: FrontmatterValue, cx: &mut Context<Self>) {
        let Some(mut fm) = self.doc.editor.doc.frontmatter.clone() else {
            return;
        };
        fm.set_field(key, value);
        self.write_frontmatter(&fm);
        self.after_editor_edit(cx);
    }

    fn insert_default_frontmatter(&mut self, cx: &mut Context<Self>) {
        if self.doc.editor.doc.frontmatter.is_some() {
            return;
        }
        let title = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled")
            .replace('-', " ");
        let template = default_hugo_frontmatter(&title, &hugo_now());
        let new_cursor = self.doc.editor.buffer.cursor() + template.len();
        self.doc
            .editor
            .buffer
            .replace_range_undoable(0..0, &template, new_cursor, new_cursor);
        self.frontmatter_pane_open = true;
        self.doc.frontmatter_collapsed = true;
        self.after_editor_edit(cx);
        self.set_notice("Added Hugo frontmatter", cx);
    }

    /// Re-runs the search. The current match becomes the first one at or
    /// after the editor's selection, so it stays where the reader is.
    fn recompute_find_matches(&mut self) {
        match find_matches_with(
            self.doc.editor.buffer.as_str(),
            self.find_input.as_str(),
            self.find_options(),
        ) {
            Ok(matches) => {
                self.find_matches = matches;
                self.find_error = None;
            }
            Err(err) => {
                self.find_matches.clear();
                self.find_error = Some(err.to_string());
            }
        }
        self.find_index = self.match_from_caret();
    }

    fn find_options(&self) -> FindOptions {
        FindOptions {
            case_sensitive: self.find_case_sensitive,
            whole_word: self.find_whole_word,
            regex: self.find_regex,
        }
    }

    /// Opens the find bar (with the replacement row when `replace`) and
    /// focuses its field. A selection on one line becomes the query.
    fn open_find(&mut self, replace: bool, cx: &mut Context<Self>) {
        let focus_replace = replace && self.find_open && self.replace_open;
        self.find_open = true;
        self.replace_open |= replace;
        self.active_input = if focus_replace {
            ActiveInput::Replace
        } else {
            ActiveInput::Find
        };
        if let Some(sel) = self.doc.editor.buffer.selected_text()
            && !sel.contains('\n')
            && sel.len() <= 80
        {
            let query = if self.find_regex {
                escape_regex(sel)
            } else {
                sel.to_owned()
            };
            self.find_input.set_text(query);
            self.find_status = None;
        }
        if focus_replace {
            self.replace_input.select_all();
        } else {
            self.find_input.select_all();
        }
        self.recompute_find_matches();
        cx.notify();
    }

    /// Flips the case, whole-word or regex option and searches again.
    fn toggle_find_option(&mut self, option: FindToggle, cx: &mut Context<Self>) {
        let flag = match option {
            FindToggle::Case => &mut self.find_case_sensitive,
            FindToggle::WholeWord => &mut self.find_whole_word,
            FindToggle::Regex => &mut self.find_regex,
        };
        *flag = !*flag;
        self.find_query_changed();
        cx.notify();
    }

    /// Replaces the current match with the replacement and moves on to the
    /// next one.
    fn replace_current(&mut self, cx: &mut Context<Self>) {
        if self.find_error.is_some() {
            return;
        }
        let Some(range) = self.find_matches.get(self.find_index).cloned() else {
            return;
        };
        let text = self.doc.editor.buffer.as_str();
        let Ok((new_text, inserted)) = replace_one(
            text,
            self.find_input.as_str(),
            range.clone(),
            self.replace_input.as_str(),
            self.find_options(),
        ) else {
            return;
        };
        let inserted_text = &new_text[inserted];
        let end = range.start + inserted_text.len();
        self.doc
            .editor
            .buffer
            .replace_range_undoable(range, inserted_text, end, end);
        self.find_status = None;
        self.after_editor_edit(cx);
        self.jump_to_current_match();
        cx.notify();
    }

    /// Replaces every match in one undo step.
    fn replace_all_matches(&mut self, cx: &mut Context<Self>) {
        if self.find_error.is_some() || self.find_matches.is_empty() {
            return;
        }
        let buffer = &self.doc.editor.buffer;
        let Ok(done) = replace_all(
            buffer.as_str(),
            self.find_input.as_str(),
            self.replace_input.as_str(),
            self.find_options(),
        ) else {
            return;
        };
        let (Some((first_old, first_new)), Some((last_old, last_new))) =
            (done.spans.first(), done.spans.last())
        else {
            return;
        };
        // Only the stretch from the first match to the last changes, so the
        // text around it, and the caret in it, stay put.
        let old_range = first_old.start..last_old.end;
        let new_text = done.text[first_new.start..last_new.end].to_owned();
        let cursor = done.map_offset(buffer.cursor());
        let anchor = done.map_offset(buffer.anchor());
        self.doc
            .editor
            .buffer
            .replace_range_undoable(old_range, &new_text, cursor, anchor);
        self.after_editor_edit(cx);
        self.find_status = Some(format!("Replaced {}", done.count));
        self.doc.editor.reveal_cursor();
        cx.notify();
    }

    /// The first match starting at or after the start of the editor's
    /// selection, wrapping around to the first match. While a match is
    /// selected, that is the match itself: narrowing or widening the query
    /// stays on it while it still matches, and otherwise moves on to the
    /// next one.
    fn match_from_caret(&self) -> usize {
        let buffer = &self.doc.editor.buffer;
        let from = buffer.cursor().min(buffer.anchor());
        self.find_matches
            .iter()
            .position(|m| m.start >= from)
            .unwrap_or(0)
    }

    /// Searches for the edited query (or case setting) and selects the
    /// current match, scrolling the editor to it.
    fn find_query_changed(&mut self) {
        self.find_status = None;
        self.recompute_find_matches();
        self.jump_to_current_match();
    }

    fn jump_to_current_match(&mut self) {
        if let Some(m) = self.find_matches.get(self.find_index).cloned() {
            let editor = &mut self.doc.editor;
            editor.buffer.move_to(m.start, false);
            editor.buffer.move_to(m.end, true);
            // The find field has focus, so the editor would not follow its
            // caret on its own.
            editor.reveal_cursor();
        }
    }

    fn step_find(&mut self, dir: isize, cx: &mut Context<Self>) {
        if self.find_matches.is_empty() {
            return;
        }
        let len = self.find_matches.len() as isize;
        let on_match =
            self.doc.editor.buffer.selection() == self.find_matches.get(self.find_index).cloned();
        let index = if on_match {
            self.find_index as isize + dir
        } else {
            // The caret is elsewhere (Find was just opened, or the reader
            // clicked in the text): step from it, to the first match after
            // it or the last one before it.
            self.match_from_caret() as isize + dir.min(0)
        };
        self.find_index = index.rem_euclid(len) as usize;
        self.jump_to_current_match();
        cx.notify();
    }

    fn alloc_doc_id(&mut self) -> DocId {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        id
    }

    fn all_docs(&self) -> impl Iterator<Item = &Document> {
        std::iter::once(&self.doc).chain(self.background_docs.iter())
    }

    /// Open documents in sidebar order.
    fn ordered_docs(&self) -> Vec<&Document> {
        self.doc_order
            .iter()
            .filter_map(|&id| self.doc_ref(id))
            .collect()
    }

    fn doc_ref(&self, id: DocId) -> Option<&Document> {
        if self.doc.id == id {
            Some(&self.doc)
        } else {
            self.background_docs.iter().find(|d| d.id == id)
        }
    }

    fn doc_mut(&mut self, id: DocId) -> Option<&mut Document> {
        if self.doc.id == id {
            Some(&mut self.doc)
        } else {
            self.background_docs.iter_mut().find(|d| d.id == id)
        }
    }

    fn find_doc_by_path(&self, path: &Path) -> Option<DocId> {
        self.all_docs()
            .find(|d| d.path.as_deref() == Some(path))
            .map(|d| d.id)
    }

    fn next_untitled_index(&self) -> usize {
        self.all_docs()
            .filter(|d| d.path.is_none())
            .map(|d| d.untitled_index)
            .max()
            .unwrap_or(0)
            + 1
    }

    /// Adds `doc` after the active document and switches to it. A pristine
    /// untitled document in the editor is replaced rather than kept.
    fn add_doc(&mut self, doc: Document, cx: &mut Context<Self>) {
        let id = doc.id;
        let replace_active = self.doc.is_pristine();
        let pos = self
            .doc_order
            .iter()
            .position(|&d| d == self.doc.id)
            .map_or(self.doc_order.len(), |p| p + 1);
        self.doc_order.insert(pos, id);
        let previous = std::mem::replace(&mut self.doc, doc);
        if replace_active {
            self.doc_order.retain(|&d| d != previous.id);
        } else {
            self.background_docs.push(previous);
        }
        self.on_active_doc_changed(cx);
    }

    fn activate_doc(&mut self, id: DocId, cx: &mut Context<Self>) {
        if self.doc.id == id {
            return;
        }
        let Some(pos) = self.background_docs.iter().position(|d| d.id == id) else {
            return;
        };
        let next = self.background_docs.swap_remove(pos);
        let previous = std::mem::replace(&mut self.doc, next);
        self.background_docs.push(previous);
        self.on_active_doc_changed(cx);
    }

    fn on_active_doc_changed(&mut self, cx: &mut Context<Self>) {
        self.active_input = ActiveInput::Editor;
        self.mouse_drag = None;
        self.drag_ticker = None;
        for doc in std::iter::once(&mut self.doc).chain(&mut self.background_docs) {
            doc.editor.end_drag(None);
        }
        self.context_menu = None;
        self.sync_fm_buffers_from_doc(None);
        if self.find_open {
            self.recompute_find_matches();
        }
        self.reveal_active_in_tree();
        self.sync_implicit_root(cx);
        self.sync_watches();
        cx.notify();
    }

    fn cycle_doc(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(id) = cycle(&self.doc_order, self.doc.id, step) {
            self.activate_doc(id, cx);
        }
    }

    /// Opens `path`, or switches to it when it is already open.
    fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = normalize_path(&path);
        if let Some(id) = self.find_doc_by_path(&path) {
            self.activate_doc(id, cx);
            return;
        }
        match read_markdown_file(&path) {
            Ok(text) => {
                let id = self.alloc_doc_id();
                let mut doc = Document::from_disk(id, path.clone(), text);
                doc.hugo_site = detect_hugo_site(&path);
                if doc.hugo_site.is_some() {
                    self.frontmatter_pane_open = true;
                    doc.frontmatter_collapsed = doc.editor.doc.frontmatter.is_some();
                }
                self.add_doc(doc, cx);
                self.config.push_recent(path);
                self.persist_config();
            }
            Err(err) => {
                self.set_notice(format!("Could not open {}: {err}", display_name(&path)), cx);
            }
        }
    }

    fn new_document(&mut self, cx: &mut Context<Self>) {
        if self.doc.is_pristine() && self.doc.editor.buffer.is_empty() {
            self.active_input = ActiveInput::Editor;
            self.set_notice("New document", cx);
            return;
        }
        let id = self.alloc_doc_id();
        let untitled_index = self.next_untitled_index();
        self.add_doc(Document::untitled(id, untitled_index, ""), cx);
        self.set_notice("New document", cx);
    }

    /// Closes document `id`, asking first if that would lose changes.
    fn close_doc(&mut self, id: DocId, cx: &mut Context<Self>) {
        let Some(doc) = self.doc_ref(id) else {
            return;
        };
        if doc.needs_save() {
            // Show the document being asked about.
            self.activate_doc(id, cx);
            self.open_confirm(ConfirmKind::CloseDoc(id), cx);
        } else {
            self.force_close_doc(id, cx);
        }
    }

    fn force_close_doc(&mut self, id: DocId, cx: &mut Context<Self>) {
        if self.doc.id == id {
            match neighbor_after_close(&self.doc_order, id) {
                Some(next) => self.activate_doc(next, cx),
                None => {
                    let fresh_id = self.alloc_doc_id();
                    self.doc_order.push(fresh_id);
                    let closed =
                        std::mem::replace(&mut self.doc, Document::untitled(fresh_id, 1, ""));
                    self.background_docs.push(closed);
                    self.on_active_doc_changed(cx);
                }
            }
        }
        self.background_docs.retain(|d| d.id != id);
        self.doc_order.retain(|&d| d != id);
        self.sync_watches();
        cx.notify();
    }

    fn add_root(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let dir = normalize_path(&dir);
        self.sidebar_open = true;
        if self.roots.iter().any(|r| r.path == dir) {
            self.set_notice(format!("{} is already open", display_name(&dir)), cx);
            return;
        }
        if detect_hugo_site(&dir).is_some() {
            self.frontmatter_pane_open = true;
        }
        let mut root = FolderRoot::new(dir.clone(), true);
        root.open_first_after_scan = self.doc.is_pristine() && self.doc_order.len() == 1;
        self.roots.push(root);
        self.reveal_active_in_tree();
        self.sync_implicit_root(cx);
        self.scan_root(&dir, cx);
        cx.notify();
    }

    fn remove_root(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self.roots.retain(|r| r.path != dir);
        let roots = &self.roots;
        self.expanded_dirs
            .retain(|p| roots.iter().any(|r| p.starts_with(&r.path)));
        self.sync_implicit_root(cx);
        self.sync_watches();
        cx.notify();
    }

    fn all_roots(&self) -> impl Iterator<Item = &FolderRoot> {
        self.roots.iter().chain(self.implicit_root.iter())
    }

    fn root_mut(&mut self, dir: &Path) -> Option<&mut FolderRoot> {
        self.roots
            .iter_mut()
            .chain(self.implicit_root.iter_mut())
            .find(|r| r.path == dir)
    }

    /// Re-reads a folder's tree on a background thread.
    fn scan_root(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let Some(root) = self.root_mut(dir) else {
            return;
        };
        root.scan_generation += 1;
        let generation = root.scan_generation;
        let recursive = root.recursive;
        let path = root.path.clone();
        cx.spawn(async move |this, cx| {
            let scan_path = path.clone();
            let scan = cx
                .background_executor()
                .spawn(async move { scan_folder(&scan_path, recursive) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_scan(&path, generation, scan, cx);
            });
        })
        .detach();
    }

    fn apply_scan(
        &mut self,
        dir: &Path,
        generation: u64,
        scan: FolderScan,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root_mut(dir) else {
            return;
        };
        // A newer scan was started since this one; let that one win.
        if root.scan_generation != generation {
            return;
        }
        let changed = !root.scanned || root.scan != scan;
        root.scanned = true;
        if changed {
            root.scan = scan;
        }
        let first_file = std::mem::take(&mut root.open_first_after_scan)
            .then(|| {
                root.scan
                    .entries
                    .iter()
                    .find(|e| !e.is_dir && e.depth == 0)
                    .map(|e| e.path.clone())
            })
            .flatten();
        if changed {
            self.sync_watches();
            self.quick_open_scans_changed();
            // The files Find in files searches changed.
            self.refresh_file_search(cx);
            cx.notify();
        }
        if let Some(path) = first_file
            && self.doc.is_pristine()
            && self.doc_order.len() == 1
        {
            self.open_path(path, cx);
        }
    }

    /// With no workspace folder open, the sidebar lists the active file's
    /// folder (and keeps listing it while an untitled document is active).
    fn sync_implicit_root(&mut self, cx: &mut Context<Self>) {
        let desired = if !self.roots.is_empty() {
            None
        } else if let Some(parent) = self.doc.path.as_ref().and_then(|p| p.parent()) {
            Some(parent.to_path_buf())
        } else {
            self.implicit_root.as_ref().map(|r| r.path.clone())
        };
        if self.implicit_root.as_ref().map(|r| &r.path) == desired.as_ref() {
            return;
        }
        self.implicit_root = desired.clone().map(|p| FolderRoot::new(p, false));
        if let Some(dir) = desired {
            self.scan_root(&dir, cx);
        }
    }

    /// Expands the folders leading to the active file.
    fn reveal_active_in_tree(&mut self) {
        let Some(path) = self.doc.path.clone() else {
            return;
        };
        for root in &mut self.roots {
            let Ok(rel) = path.strip_prefix(&root.path) else {
                continue;
            };
            root.expanded = true;
            let mut dir = root.path.clone();
            let parents: Vec<_> = rel
                .parent()
                .into_iter()
                .flat_map(Path::components)
                .collect();
            for component in parents {
                dir.push(component);
                self.expanded_dirs.insert(dir.clone());
            }
        }
    }

    /// Watches every scanned folder and the folder of every open file.
    fn sync_watches(&mut self) {
        let mut desired: HashSet<PathBuf> = HashSet::new();
        for root in self.all_roots() {
            desired.insert(root.path.clone());
            desired.extend(root.scan.dirs.iter().cloned());
        }
        for doc in self.all_docs() {
            if let Some(parent) = doc.path.as_ref().and_then(|p| p.parent()) {
                desired.insert(parent.to_path_buf());
            }
        }
        self.watcher.sync(desired);
    }

    fn process_fs_changes(&mut self, cx: &mut Context<Self>) {
        let changes = self.watcher.take_changes();
        if changes.is_empty() {
            return;
        }
        if changes.rescan {
            self.refresh_from_disk(cx);
            self.refresh_file_search(cx);
            return;
        }
        let changed_docs: Vec<DocId> = self
            .all_docs()
            .filter(|d| d.path.as_ref().is_some_and(|p| changes.paths.contains(p)))
            .map(|d| d.id)
            .collect();
        let docs_changed = !changed_docs.is_empty();
        for id in changed_docs {
            self.check_doc_on_disk(id, cx);
        }
        let stale_roots: Vec<PathBuf> = self
            .all_roots()
            .filter(|r| {
                changes
                    .paths
                    .iter()
                    .any(|p| change_affects_folder(&r.path, r.recursive, &r.scan.dirs, p))
            })
            .map(|r| r.path.clone())
            .collect();
        // Find in files shows what is on disk: search again, once the scan
        // (below) has listed new and vanished files too.
        if docs_changed || !stale_roots.is_empty() {
            self.refresh_file_search(cx);
        }
        for dir in stale_roots {
            self.scan_root(&dir, cx);
        }
    }

    /// Re-reads every open file and folder.
    fn refresh_from_disk(&mut self, cx: &mut Context<Self>) {
        let docs: Vec<DocId> = self
            .all_docs()
            .filter(|d| d.path.is_some())
            .map(|d| d.id)
            .collect();
        for id in docs {
            self.check_doc_on_disk(id, cx);
        }
        let dirs: Vec<PathBuf> = self.all_roots().map(|r| r.path.clone()).collect();
        for dir in dirs {
            self.scan_root(&dir, cx);
        }
    }

    fn check_doc_on_disk(&mut self, id: DocId, cx: &mut Context<Self>) {
        let Some(path) = self.doc_ref(id).and_then(|d| d.path.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let read_path = path.clone();
            let read = cx
                .background_executor()
                .spawn(async move { read_disk(&read_path) })
                .await;
            let _ = this.update(cx, |this, cx| this.apply_disk_read(id, &path, read, cx));
        })
        .detach();
    }

    fn apply_disk_read(&mut self, id: DocId, path: &Path, read: DiskRead, cx: &mut Context<Self>) {
        let is_active = self.doc.id == id;
        let Some(doc) = self.doc_mut(id) else {
            return;
        };
        // Saved under a new name while the read was in flight.
        if doc.path.as_deref() != Some(path) {
            return;
        }
        let name = doc.file_name();
        match doc.apply_disk_read(read) {
            DiskOutcome::Unchanged => return,
            DiskOutcome::Synced => {}
            DiskOutcome::Reloaded => {
                if is_active {
                    self.sync_fm_buffers_from_doc(None);
                    if self.find_open {
                        self.recompute_find_matches();
                    }
                }
                self.set_notice(format!("Reloaded {name}: it changed on disk"), cx);
            }
            DiskOutcome::Conflict => {
                self.set_notice(
                    format!("{name} changed on disk while you were editing it"),
                    cx,
                );
            }
            DiskOutcome::Deleted => {
                self.set_notice(format!("{name} was deleted or moved on disk"), cx);
            }
        }
        cx.notify();
    }

    /// Replaces the active document with the newer text on disk.
    fn reload_active_from_disk(&mut self, cx: &mut Context<Self>) {
        if let DiskState::Changed(text) = self.doc.disk.clone() {
            self.doc.reload_from(text);
            self.sync_fm_buffers_from_doc(None);
            if self.find_open {
                self.recompute_find_matches();
            }
            self.set_notice(format!("Reloaded {}", self.doc.file_name()), cx);
        }
        cx.notify();
    }

    /// Writes the active document over the newer text on disk.
    fn overwrite_disk_with_active(&mut self, cx: &mut Context<Self>) {
        if let DiskState::Changed(text) = std::mem::replace(&mut self.doc.disk, DiskState::InSync) {
            self.doc.saved = text;
        }
        self.save_current(cx);
    }

    fn save_current(&mut self, cx: &mut Context<Self>) {
        self.save_doc(self.doc.id, AfterSave::Nothing, cx);
    }

    /// Saves document `id` to its file (asking where, if it has none yet),
    /// then does `after`.
    fn save_doc(&mut self, id: DocId, after: AfterSave, cx: &mut Context<Self>) {
        let Some(doc) = self.doc_ref(id) else {
            return;
        };
        match doc.path.clone() {
            Some(path) => {
                if self.write_doc(id, path, cx) {
                    self.run_after_save(after, cx);
                }
            }
            None => {
                self.activate_doc(id, cx);
                self.save_as_dialog(after, cx);
            }
        }
    }

    /// Writes document `id` to `path`. When `path` is the document's own
    /// file and something else changed it since it was loaded, nothing is
    /// written: the person is asked to reload or overwrite instead.
    fn write_doc(&mut self, id: DocId, path: PathBuf, cx: &mut Context<Self>) -> bool {
        let path = normalize_path(&path);
        let name = display_name(&path);
        let Some(doc) = self.doc_ref(id) else {
            return false;
        };
        let same_file = doc.path.as_deref() == Some(path.as_path());
        if same_file
            && let DiskRead::Text(on_disk) = read_disk(&path)
            && on_disk != doc.saved
            && on_disk != doc.editor.buffer.as_str()
        {
            if let Some(doc) = self.doc_mut(id) {
                doc.disk = DiskState::Changed(on_disk);
            }
            self.activate_doc(id, cx);
            self.set_notice(
                format!("{name} changed on disk: reload it or overwrite it"),
                cx,
            );
            return false;
        }
        let content = doc.editor.buffer.as_str().to_string();
        if let Err(err) = write_atomic(&path, content.as_bytes()) {
            self.set_notice(format!("Could not save {name}: {err}"), cx);
            return false;
        }
        if !same_file {
            // Another open document for the file just overwritten is stale.
            let stale: Vec<DocId> = self
                .all_docs()
                .filter(|d| d.id != id && d.path.as_deref() == Some(path.as_path()))
                .map(|d| d.id)
                .collect();
            for other in stale {
                self.force_close_doc(other, cx);
            }
        }
        if let Some(doc) = self.doc_mut(id) {
            doc.saved = content;
            doc.disk = DiskState::InSync;
            if !same_file {
                doc.hugo_site = detect_hugo_site(&path);
                doc.path = Some(path.clone());
                doc.untitled_index = 0;
            }
        }
        self.config.push_recent(path.clone());
        self.persist_config();
        if !same_file {
            if self.doc.id == id {
                self.reveal_active_in_tree();
                self.sync_implicit_root(cx);
            }
            self.sync_watches();
        }
        // List a newly created file right away rather than waiting for the
        // watcher.
        let rescan: Vec<PathBuf> = self
            .all_roots()
            .filter(|r| path.starts_with(&r.path) && !r.scan.entries.iter().any(|e| e.path == path))
            .map(|r| r.path.clone())
            .collect();
        for dir in rescan {
            self.scan_root(&dir, cx);
        }
        self.set_notice(format!("Saved {name}"), cx);
        true
    }

    fn run_after_save(&mut self, after: AfterSave, cx: &mut Context<Self>) {
        match after {
            AfterSave::Nothing => {}
            AfterSave::CloseDoc(id) => {
                if self.doc_ref(id).is_some_and(|d| !d.needs_save()) {
                    self.force_close_doc(id, cx);
                }
            }
            AfterSave::CloseWindow => self.close_window(cx),
            AfterSave::InsertImages => self.insert_pending_images(cx),
        }
    }

    /// Whether the window may close now. When documents have unsaved
    /// changes, asks about them instead and returns false.
    fn window_close_allowed(&mut self, cx: &mut Context<Self>) -> bool {
        if self.closing_window || !self.all_docs().any(Document::needs_save) {
            self.finish_session();
            return true;
        }
        self.open_confirm(ConfirmKind::CloseWindow, cx);
        false
    }

    fn close_window(&mut self, cx: &mut Context<Self>) {
        if !self.window_close_allowed(cx) {
            return;
        }
        if let Some(handle) = self.window_handle {
            // The window cannot be updated while it is dispatching the event
            // that got us here.
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
    }

    fn save_all_then_close(&mut self, cx: &mut Context<Self>) {
        let with_paths: Vec<(DocId, PathBuf)> = self
            .all_docs()
            .filter(|d| d.needs_save())
            .filter_map(|d| d.path.clone().map(|p| (d.id, p)))
            .collect();
        for (id, path) in with_paths {
            if !self.write_doc(id, path, cx) {
                // write_doc said why; stay open.
                self.activate_doc(id, cx);
                return;
            }
        }
        // Untitled documents need a Save As each; closing is retried after.
        let untitled = self.all_docs().find(|d| d.needs_save()).map(|d| d.id);
        if let Some(id) = untitled {
            self.save_doc(id, AfterSave::CloseWindow, cx);
            return;
        }
        self.close_window(cx);
    }

    fn open_confirm(&mut self, kind: ConfirmKind, cx: &mut Context<Self>) {
        self.palette_open = false;
        if matches!(self.active_input, ActiveInput::Palette) {
            self.active_input = ActiveInput::Editor;
        }
        self.confirm = Some(ConfirmPrompt { kind, selected: 0 });
        cx.notify();
    }

    fn resolve_confirm(&mut self, choice: ConfirmChoice, cx: &mut Context<Self>) {
        let Some(prompt) = self.confirm.take() else {
            return;
        };
        match (prompt.kind, choice) {
            (_, ConfirmChoice::Cancel) => {}
            (ConfirmKind::CloseDoc(id), ConfirmChoice::Discard) => self.force_close_doc(id, cx),
            (ConfirmKind::CloseDoc(id), ConfirmChoice::Save) => {
                self.save_doc(id, AfterSave::CloseDoc(id), cx);
            }
            (ConfirmKind::CloseWindow, ConfirmChoice::Discard) => {
                self.closing_window = true;
                self.close_window(cx);
            }
            (ConfirmKind::CloseWindow, ConfirmChoice::Save) => self.save_all_then_close(cx),
        }
        cx.notify();
    }

    fn dialog_start_dir(&self) -> Option<PathBuf> {
        self.doc
            .path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| self.roots.last().map(|r| r.path.clone()))
    }

    fn open_file_dialog(&mut self, cx: &mut Context<Self>) {
        let start_dir = self.dialog_start_dir();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new().add_filter(
                        "Markdown",
                        &["md", "markdown", "mdown", "mkd", "mdx", "txt"],
                    );
                    if let Some(dir) = start_dir {
                        dlg = dlg.set_directory(dir);
                    }
                    dlg.pick_files()
                })
                .await;
            if let Some(paths) = picked {
                let _ = this.update(cx, |this, cx| {
                    for path in paths {
                        this.open_path(path, cx);
                    }
                    this.active_input = ActiveInput::Editor;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn open_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let start_dir = self
            .roots
            .last()
            .and_then(|r| r.path.parent().map(Path::to_path_buf))
            .or_else(|| self.dialog_start_dir());
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new();
                    if let Some(dir) = start_dir {
                        dlg = dlg.set_directory(dir);
                    }
                    dlg.pick_folders()
                })
                .await;
            if let Some(dirs) = picked {
                let _ = this.update(cx, |this, cx| {
                    for dir in dirs {
                        this.add_root(dir, cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn save_as_dialog(&mut self, after: AfterSave, cx: &mut Context<Self>) {
        let id = self.doc.id;
        let start_dir = self.dialog_start_dir();
        let suggested = self.doc.file_name();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new()
                        .set_file_name(&suggested)
                        .add_filter("Markdown", &["md", "markdown", "txt"]);
                    if let Some(dir) = start_dir {
                        dlg = dlg.set_directory(dir);
                    }
                    dlg.save_file()
                })
                .await;
            if let Some(path) = picked {
                let _ = this.update(cx, |this, cx| {
                    if this.write_doc(id, path, cx) {
                        this.run_after_save(after, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// The print job for the active document, as it is in the editor (saved
    /// or not).
    fn print_job(&self) -> filament_print::PrintJob {
        crate::print::job(
            &self.doc.file_name(),
            self.doc.editor.buffer.as_str(),
            self.doc.path.as_deref(),
        )
    }

    /// Opens the desktop's print dialog for the active document and prints it
    /// on the paper chosen there.
    fn print_document(&mut self, cx: &mut Context<Self>) {
        if self.printing {
            self.set_notice("Already printing", cx);
            return;
        }
        let job = self.print_job();
        self.printing = true;
        self.set_notice("Opening the print dialog…", cx);
        cx.spawn(async move |this, cx| {
            // Blocks for as long as the dialog is open.
            let result = cx
                .background_executor()
                .spawn(async move { filament_print::portal::print(&job, crate::print::MARGIN_MM) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.printing = false;
                match result {
                    Ok(Some(pages)) => this.set_notice(
                        format!("Sent {} to the printer", crate::print::pages(pages)),
                        cx,
                    ),
                    // Cancelled in the dialog.
                    Ok(None) => this.set_notice("Printing cancelled", cx),
                    Err(filament_print::portal::PrintError::NoPortal) => this.set_notice(
                        "Printing needs the desktop's print service; use Export as PDF instead",
                        cx,
                    ),
                    Err(err) => this.set_notice(format!("Could not print: {err}"), cx),
                }
            });
        })
        .detach();
    }

    /// Saves the active document, laid out on the locale's paper, as a PDF
    /// chosen in a save dialog.
    fn export_pdf_dialog(&mut self, cx: &mut Context<Self>) {
        let job = self.print_job();
        let start_dir = self.dialog_start_dir();
        let suggested = crate::print::pdf_file_name(&self.doc.file_name());
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new()
                        .set_file_name(&suggested)
                        .add_filter("PDF", &["pdf"]);
                    if let Some(dir) = start_dir {
                        dlg = dlg.set_directory(dir);
                    }
                    dlg.save_file()
                })
                .await;
            let Some(path) = picked else {
                return;
            };
            let target = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let pdf = filament_print::render_pdf(&job, &crate::print::export_page())
                        .map_err(|e| format!("{e:#}"))?;
                    std::fs::write(&target, &pdf.bytes).map_err(|e| e.to_string())?;
                    Ok::<usize, String>(pdf.pages)
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(pages) => this.set_notice(
                    format!(
                        "Exported {} to {}",
                        crate::print::pages(pages),
                        display_name(&path)
                    ),
                    cx,
                ),
                Err(err) => this.set_notice(
                    format!("Could not export {}: {err}", display_name(&path)),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Steps System, Light, Dark, and back to System.
    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.set_theme_preference(next_theme_preference(self.theme_pref), cx);
    }

    fn set_theme_preference(&mut self, pref: ThemePreference, cx: &mut Context<Self>) {
        self.theme_pref = pref;
        self.theme_mode = pref.resolve(self.system_appearance);
        self.sync_field_theme(cx);
        self.persist_config();
        self.set_notice(theme_notice(pref, self.theme_mode), cx);
    }

    fn adjust_zoom(&mut self, delta: i16, cx: &mut Context<Self>) {
        let next = (self.zoom_percent as i16 + delta)
            .clamp(MIN_ZOOM_PERCENT as i16, MAX_ZOOM_PERCENT as i16) as u16;
        self.zoom_percent = next;
        self.persist_config();
        self.set_notice(format!("Zoom: {next}%"), cx);
    }

    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom_percent = DEFAULT_ZOOM_PERCENT;
        self.persist_config();
        self.set_notice("Zoom: 100%", cx);
    }

    /// The checker, when spell check is on and its dictionary has loaded.
    fn active_spell(&self) -> Option<&SpellChecker> {
        self.spell.as_ref().filter(|_| self.config.spell_check)
    }

    /// Loads the dictionary in the background if spell check is on and it is
    /// not loaded yet.
    fn load_spell_checker(&mut self, cx: &mut Context<Self>) {
        if !self.config.spell_check || self.spell.is_some() || self.spell_loading {
            return;
        }
        self.spell_loading = true;
        let language = self.config.spell_language.clone();
        let task = cx.background_spawn(async move { SpellChecker::load(language.as_deref()) });
        cx.spawn(async move |this, cx| {
            let loaded = task.await;
            this.update(cx, |this, cx| {
                this.spell_loading = false;
                match loaded {
                    Ok(checker) => this.spell = Some(checker),
                    Err(err) => this.set_notice(format!("Spell check is unavailable: {err}"), cx),
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn toggle_spell_check(&mut self, cx: &mut Context<Self>) {
        self.config.spell_check = !self.config.spell_check;
        self.context_menu = None;
        self.persist_config();
        if !self.config.spell_check {
            self.set_notice("Spell check off", cx);
        } else if let Some(checker) = &self.spell {
            let msg = format!("Spell check on · {}", checker.language());
            self.set_notice(msg, cx);
        } else {
            self.set_notice("Spell check on", cx);
            self.load_spell_checker(cx);
        }
    }

    /// A menu of suggestions for the misspelled word at `byte`, if there is
    /// one.
    fn spelling_menu(&self, byte: usize) -> Option<ContextMenu> {
        let checker = self.active_spell()?;
        let range = self.doc.editor.misspelling_at(byte, checker)?;
        let word = self.doc.editor.buffer.as_str()[range.clone()].to_string();
        let suggestions = checker.suggest(&word, SPELL_SUGGESTION_LIMIT);
        Some(ContextMenu::new(self.doc.id, range.start).with_spelling(range, word, suggestions))
    }

    /// Opens the suggestions menu for the misspelled word at `byte`, its
    /// first row highlighted for the keyboard. Returns false when there is
    /// none there.
    fn open_spell_menu(&mut self, byte: usize, cx: &mut Context<Self>) -> bool {
        let Some(mut menu) = self.spelling_menu(byte) else {
            return false;
        };
        menu.highlighted = menu_first_selectable(&menu.items);
        self.context_menu = Some(menu);
        cx.notify();
        true
    }

    /// Opens suggestions for the misspelled word at the caret (Ctrl+.).
    fn spelling_suggestions_at_caret(&mut self, cx: &mut Context<Self>) {
        if self.active_spell().is_none() {
            self.spell_unavailable_notice(cx);
            return;
        }
        let cursor = self.doc.editor.buffer.cursor();
        if !self.open_spell_menu(cursor, cx) {
            self.set_notice("No misspelled word at the caret", cx);
        }
    }

    /// Selects the next (or previous) misspelled word and opens its
    /// suggestions (F7 / Shift+F7).
    fn jump_to_misspelling(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(checker) = self.active_spell() else {
            self.spell_unavailable_notice(cx);
            return;
        };
        let buffer = &self.doc.editor.buffer;
        let from = if forward {
            buffer.cursor().max(buffer.anchor())
        } else {
            buffer.cursor().min(buffer.anchor())
        };
        let Some(range) = self.doc.editor.next_misspelling(from, forward, checker) else {
            self.context_menu = None;
            self.set_notice("No misspelled words", cx);
            return;
        };
        let buffer = &mut self.doc.editor.buffer;
        buffer.move_to(range.start, false);
        buffer.move_to(range.end, true);
        self.open_spell_menu(range.start, cx);
    }

    fn spell_unavailable_notice(&mut self, cx: &mut Context<Self>) {
        let msg = if !self.config.spell_check {
            "Spell check is off"
        } else if self.spell_loading {
            "Spell check is still loading"
        } else {
            "Spell check is unavailable: no dictionary is loaded"
        };
        self.set_notice(msg, cx);
    }

    fn choose_menu_item(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        cx.notify();
        // Disk reloads and switching documents bypass the menu; never act
        // on a document it was not opened on.
        let Some(action) = menu.action(idx).filter(|_| menu.doc == self.doc.id) else {
            return;
        };
        if action == MenuAction::Paste && self.paste_image_from_clipboard(cx) {
            return;
        }
        match &action {
            MenuAction::OpenLink(target) => return self.open_link(target, cx),
            MenuAction::CopyLink(target) => return self.copy_link(target, cx),
            _ => {}
        }
        let buffer = &mut self.doc.editor.buffer;
        let edited = match action {
            MenuAction::ReplaceWord(replacement) => {
                // The menu closes on every edit, but disk reloads and the
                // like bypass that; never replace text that has changed.
                let Some((range, word)) = menu.word else {
                    return;
                };
                if buffer.as_str().get(range.clone()) != Some(word.as_str()) {
                    return;
                }
                // Keep the caret where it was, shifted past the new word.
                let new_end = range.start + replacement.len();
                let shift = |ix: usize| {
                    if ix >= range.end {
                        ix - range.end + new_end
                    } else if ix > range.start {
                        new_end
                    } else {
                        ix
                    }
                };
                let cursor = shift(buffer.cursor());
                let anchor = shift(buffer.anchor());
                buffer.replace_range_undoable(range, &replacement, cursor, anchor);
                true
            }
            MenuAction::AddToDictionary | MenuAction::IgnoreWord => {
                let Some((_, word)) = menu.word else {
                    return;
                };
                if let Some(checker) = self.spell.as_mut() {
                    checker.accept(&word);
                }
                let notice = if action == MenuAction::IgnoreWord {
                    format!("Ignoring “{word}” until you quit")
                } else {
                    match save_personal_word(&word) {
                        Ok(()) => format!("Added “{word}” to the dictionary"),
                        Err(err) => format!(
                            "“{word}” is accepted until you quit, but could not be saved: {err}"
                        ),
                    }
                };
                self.set_notice(notice, cx);
                return;
            }
            MenuAction::OpenLink(_) | MenuAction::CopyLink(_) => return,
            MenuAction::Undo => buffer.undo(),
            MenuAction::Redo => buffer.redo(),
            MenuAction::Cut => buffer.cut_selection(false, cx),
            MenuAction::Copy => {
                buffer.copy_selection(false, cx);
                false
            }
            MenuAction::Paste => buffer.paste_from_clipboard(true, cx),
            MenuAction::Delete => buffer.delete_selection(),
            MenuAction::SelectAll => {
                buffer.select_all();
                buffer.publish_primary(false, cx);
                false
            }
        };
        self.active_input = ActiveInput::Editor;
        if edited {
            self.after_editor_edit(cx);
        }
    }

    fn on_editor_right_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.active_input = ActiveInput::Editor;
        if self.dragging() {
            return;
        }
        let editor = &mut self.doc.editor;
        let idx = editor.byte_index_for_point(event.position);
        // Outside the selection, the caret moves to the click, so the menu
        // acts there; on it, the selection stays for Cut and Copy.
        if !editor.is_on_selection(event.position) {
            editor.buffer.place_cursor(idx, false);
        }
        let mut menu = self
            .spelling_menu(idx)
            .unwrap_or_else(|| ContextMenu::new(self.doc.id, idx));
        if let Some(link) = self.link_at_point(event.position) {
            menu = menu.with_link(&link.target);
        }
        self.context_menu = Some(menu.with_editing(&self.doc.editor.buffer));
        cx.notify();
    }

    fn render_context_menu(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self
            .context_menu
            .as_ref()
            .filter(|m| m.doc == self.doc.id)?;
        let weak_select = cx.entity().downgrade();
        let weak_highlight = cx.entity().downgrade();
        let panel = fl_menu(
            "context-menu",
            &menu.items,
            menu.highlighted,
            theme,
            move |idx, _window, cx| {
                let _ = weak_select.update(cx, |this, cx| this.choose_menu_item(*idx, cx));
            },
            move |idx, _window, cx| {
                let _ = weak_highlight.update(cx, |this, cx| {
                    if let Some(menu) = this.context_menu.as_mut() {
                        menu.highlighted = *idx;
                        cx.notify();
                    }
                });
            },
        )
        .into_any_element();

        // An invisible layer that closes the menu on any click or scroll
        // outside it. Right-clicks pass through, so right-clicking elsewhere
        // opens a menu there straight away.
        Some(
            div()
                .id("context-menu-layer")
                .absolute()
                .inset_0()
                .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.context_menu = None;
                    if event.button != MouseButton::Right {
                        cx.stop_propagation();
                    }
                    cx.notify();
                }))
                .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                }))
                .child(self.doc.editor.popup_at(menu.at, panel))
                .into_any_element(),
        )
    }

    fn toggle_task_at_line(&mut self, line_idx: usize, cx: &mut Context<Self>) {
        if self.doc.editor.toggle_task_at_line(line_idx) {
            self.after_editor_edit(cx);
        }
    }

    fn filtered_palette(&self) -> Vec<&'static PaletteEntry> {
        let q = self.palette_input.as_str().trim().to_lowercase();
        if q.is_empty() {
            return PALETTE_ENTRIES.iter().collect();
        }
        PALETTE_ENTRIES
            .iter()
            .filter(|e| e.label.to_lowercase().contains(&q))
            .collect()
    }

    fn run_palette_action(&mut self, action: PaletteAction, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.active_input = ActiveInput::Editor;
        match action {
            PaletteAction::NewFile => self.new_document(cx),
            PaletteAction::OpenFile => self.open_file_dialog(cx),
            PaletteAction::OpenFolder => self.open_folder_dialog(cx),
            PaletteAction::Save => self.save_current(cx),
            PaletteAction::SaveAs => self.save_as_dialog(AfterSave::Nothing, cx),
            PaletteAction::Print => self.print_document(cx),
            PaletteAction::ExportPdf => self.export_pdf_dialog(cx),
            PaletteAction::ExportHtml(images) => self.export_html_dialog(images, cx),
            PaletteAction::CloseDocument => self.close_doc(self.doc.id, cx),
            PaletteAction::NextDocument => self.cycle_doc(1, cx),
            PaletteAction::PreviousDocument => self.cycle_doc(-1, cx),
            PaletteAction::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                self.persist_config();
                cx.notify();
            }
            PaletteAction::ToggleFrontmatterPane => {
                self.frontmatter_pane_open = !self.frontmatter_pane_open;
                if self.frontmatter_pane_open {
                    self.sync_fm_buffers_from_doc(None);
                } else if matches!(self.active_input, ActiveInput::FrontmatterField(_)) {
                    self.active_input = ActiveInput::Editor;
                }
                cx.notify();
            }
            PaletteAction::ToggleFrontmatterCollapse => {
                if self.doc.editor.doc.frontmatter.is_some() {
                    self.doc.frontmatter_collapsed = !self.doc.frontmatter_collapsed;
                    if self.doc.frontmatter_collapsed {
                        // Move caret below frontmatter if it was sitting inside it.
                        if let Some(ref fm) = self.doc.editor.doc.frontmatter
                            && self.doc.editor.buffer.cursor() <= fm.byte_range.end
                        {
                            let after =
                                (fm.byte_range.end + 1).min(self.doc.editor.buffer.as_str().len());
                            self.doc.editor.buffer.place_cursor(after, false);
                        }
                    }
                    cx.notify();
                }
            }
            PaletteAction::ToggleFocusMode => {
                self.focus_mode = !self.focus_mode;
                if self.focus_mode {
                    self.sidebar_open = false;
                }
                self.persist_config();
                self.set_notice(
                    if self.focus_mode {
                        "Focus mode on"
                    } else {
                        "Focus mode off"
                    },
                    cx,
                );
            }
            PaletteAction::ToggleFind => self.open_find(false, cx),
            PaletteAction::ToggleReplace => self.open_find(true, cx),
            PaletteAction::ToggleTheme => self.toggle_theme(cx),
            PaletteAction::SetTheme(pref) => self.set_theme_preference(pref, cx),
            PaletteAction::ZoomIn => self.adjust_zoom(ZOOM_STEP_PERCENT as i16, cx),
            PaletteAction::ZoomOut => self.adjust_zoom(-(ZOOM_STEP_PERCENT as i16), cx),
            PaletteAction::ZoomReset => self.reset_zoom(cx),
            PaletteAction::FormatBold => self.apply_format(MarkdownFormat::Bold, cx),
            PaletteAction::FormatItalic => self.apply_format(MarkdownFormat::Italic, cx),
            PaletteAction::FormatCode => self.apply_format(MarkdownFormat::Code, cx),
            PaletteAction::FormatStrike => self.apply_format(MarkdownFormat::Strikethrough, cx),
            PaletteAction::FormatLink => self.apply_format(MarkdownFormat::Link, cx),
            PaletteAction::Heading1 => self.apply_format(MarkdownFormat::Heading(1), cx),
            PaletteAction::Heading2 => self.apply_format(MarkdownFormat::Heading(2), cx),
            PaletteAction::Heading3 => self.apply_format(MarkdownFormat::Heading(3), cx),
            PaletteAction::BulletList => self.apply_format(MarkdownFormat::BulletList, cx),
            PaletteAction::NumberedList => self.apply_format(MarkdownFormat::NumberedList, cx),
            PaletteAction::Checklist => self.apply_format(MarkdownFormat::TaskList, cx),
            PaletteAction::Quote => self.apply_format(MarkdownFormat::Quote, cx),
            PaletteAction::ToggleSpellCheck => self.toggle_spell_check(cx),
            PaletteAction::SpellingSuggestions => self.spelling_suggestions_at_caret(cx),
            PaletteAction::NextMisspelling => self.jump_to_misspelling(true, cx),
            PaletteAction::PreviousMisspelling => self.jump_to_misspelling(false, cx),
            PaletteAction::OpenLink => {
                if !self.open_link_at_caret(cx) {
                    self.set_notice("No link at the caret", cx);
                }
            }
            PaletteAction::ToggleTask => {
                if self.doc.editor.toggle_task_at_cursor() {
                    self.after_editor_edit(cx);
                }
            }
            PaletteAction::Files(action) => self.run_files_action(action, cx),
        }
    }

    fn apply_format(&mut self, format: MarkdownFormat, cx: &mut Context<Self>) {
        self.doc.editor.apply_format(format);
        self.after_editor_edit(cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (input, doc, selection) = self.selection_snapshot();
        self.handle_key_down(event, window, cx);
        // Shift+arrows, Ctrl+A, and the like select too. Only a change made
        // here counts: coming back to text that is still selected must not
        // take the primary selection from another app.
        let after = self.selection_snapshot();
        if after.0 == input && after.1 == doc && after.2 != selection {
            self.publish_primary(cx);
        }
    }

    /// Which text has focus, and its selection.
    fn selection_snapshot(&self) -> (ActiveInput, DocId, Option<Range<usize>>) {
        let selection = self.active_buffer().and_then(TextBuffer::selection);
        (self.active_input, self.doc.id, selection)
    }

    /// Offers the focused text's selection, if it has one, as the primary
    /// selection (middle-click paste).
    fn publish_primary(&self, cx: &mut Context<Self>) {
        if let Some(buffer) = self.active_buffer() {
            buffer.publish_primary(false, cx);
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        let key_owned = canonical_key(&ks.key);
        let key = key_owned.as_str();

        // A button tabbed to: Tab moves on, and any other key gives focus back to
        // the text and then does what it always does.
        if filament_ui::fl_route_control_key(&self.focus_handle, ks, window, cx) {
            cx.stop_propagation();
            return;
        }
        // Tab indents in the editor; right after Escape it moves to the buttons.
        if std::mem::take(&mut self.tab_leaves_editor)
            && let Some(forward) = filament_ui::tab_direction(ks)
        {
            cx.stop_propagation();
            filament_ui::fl_focus_step(forward, window);
            return;
        }

        if key == "escape" && self.cancel_text_drag(cx) {
            cx.stop_propagation();
            return;
        }

        // An open "unsaved changes" prompt takes every key.
        if let Some(prompt) = self.confirm.as_mut() {
            cx.stop_propagation();
            let count = CONFIRM_CHOICES.len();
            match key {
                "escape" => self.resolve_confirm(ConfirmChoice::Cancel, cx),
                "enter" | "space" => {
                    let choice = CONFIRM_CHOICES[prompt.selected];
                    self.resolve_confirm(choice, cx);
                }
                "left" => {
                    prompt.selected = (prompt.selected + count - 1) % count;
                    cx.notify();
                }
                "right" => {
                    prompt.selected = (prompt.selected + 1) % count;
                    cx.notify();
                }
                "tab" => {
                    prompt.selected = if shift {
                        (prompt.selected + count - 1) % count
                    } else {
                        (prompt.selected + 1) % count
                    };
                    cx.notify();
                }
                _ => {}
            }
            return;
        }

        // The spelling menu takes navigation keys; any other key closes it and
        // then does what it normally does.
        if let Some(menu) = self.context_menu.as_mut() {
            let step = match key {
                "up" => Some(-1),
                "down" => Some(1),
                "tab" => Some(if shift { -1 } else { 1 }),
                _ => None,
            };
            if let Some(delta) = step {
                cx.stop_propagation();
                menu.highlighted = menu_step(&menu.items, menu.highlighted, delta);
                cx.notify();
                return;
            }
            match key {
                "enter" => {
                    cx.stop_propagation();
                    match menu.highlighted {
                        Some(idx) => self.choose_menu_item(idx, cx),
                        None => {
                            self.context_menu = None;
                            cx.notify();
                        }
                    }
                    return;
                }
                "escape" => {
                    cx.stop_propagation();
                    self.context_menu = None;
                    cx.notify();
                    return;
                }
                _ => {
                    self.context_menu = None;
                    cx.notify();
                }
            }
        }

        // Go to file, Find in files, and the folder tree's menu and fields.
        if self.handle_files_key(ks, window, cx) {
            return;
        }

        // Global shortcuts
        if ctrl && key == "k" {
            self.palette_open = !self.palette_open;
            if self.palette_open {
                self.palette_input.clear();
                self.palette_selected = 0;
                self.active_input = ActiveInput::Palette;
            } else {
                self.active_input = ActiveInput::Editor;
            }
            cx.notify();
            return;
        }

        if key == "escape" {
            if self.palette_open {
                self.palette_open = false;
                self.active_input = ActiveInput::Editor;
                cx.notify();
                return;
            }
            if self.find_open {
                self.find_open = false;
                self.active_input = ActiveInput::Editor;
                cx.notify();
                return;
            }
            self.tab_leaves_editor = self.active_input == ActiveInput::Editor;
        }

        // Command Palette input
        if self.palette_open && self.active_input == ActiveInput::Palette {
            let entries = self.filtered_palette();
            match key {
                "down" => {
                    if !entries.is_empty() {
                        self.palette_selected = (self.palette_selected + 1) % entries.len();
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "up" => {
                    if !entries.is_empty() {
                        self.palette_selected =
                            (self.palette_selected + entries.len() - 1) % entries.len();
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "enter" => {
                    if let Some(entry) = entries.get(self.palette_selected) {
                        self.run_palette_action(entry.action, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => {
                    if self.palette_input.handle_keystroke(ks, false, false, cx)
                        != InputKeyOutcome::Ignored
                    {
                        cx.stop_propagation();
                        self.palette_selected = 0;
                        cx.notify();
                    }
                    return;
                }
            }
        }

        if self.active_input == ActiveInput::Editor
            && let Some(format) = MarkdownFormat::for_keystroke(ks)
        {
            cx.stop_propagation();
            self.apply_format(format, cx);
            return;
        }

        // Global Ctrl shortcuts (when palette is closed)
        if ctrl {
            match key {
                "s" => {
                    if shift {
                        self.save_as_dialog(AfterSave::Nothing, cx);
                    } else {
                        self.save_current(cx);
                    }
                    return;
                }
                "o" => {
                    if shift {
                        self.open_folder_dialog(cx);
                    } else {
                        self.open_file_dialog(cx);
                    }
                    return;
                }
                "n" => {
                    self.new_document(cx);
                    return;
                }
                "p" if !shift => {
                    self.print_document(cx);
                    return;
                }
                "w" => {
                    self.close_doc(self.doc.id, cx);
                    return;
                }
                "tab" => {
                    self.cycle_doc(if shift { -1 } else { 1 }, cx);
                    return;
                }
                "pagedown" => {
                    self.cycle_doc(1, cx);
                    return;
                }
                "pageup" => {
                    self.cycle_doc(-1, cx);
                    return;
                }
                "f" => {
                    if shift {
                        self.run_palette_action(PaletteAction::ToggleFocusMode, cx);
                    } else {
                        self.run_palette_action(PaletteAction::ToggleFind, cx);
                    }
                    return;
                }
                "h" if !shift => {
                    self.run_palette_action(PaletteAction::ToggleReplace, cx);
                    return;
                }
                "\\" => {
                    self.run_palette_action(PaletteAction::ToggleSidebar, cx);
                    return;
                }
                "m" if shift => {
                    self.run_palette_action(PaletteAction::ToggleFrontmatterPane, cx);
                    return;
                }
                "h" if shift => {
                    self.run_palette_action(PaletteAction::ToggleFrontmatterCollapse, cx);
                    return;
                }
                "t" if shift => {
                    self.toggle_theme(cx);
                    return;
                }
                "=" | "+" => {
                    self.adjust_zoom(ZOOM_STEP_PERCENT as i16, cx);
                    return;
                }
                "-" => {
                    self.adjust_zoom(-(ZOOM_STEP_PERCENT as i16), cx);
                    return;
                }
                "0" => {
                    self.reset_zoom(cx);
                    return;
                }
                "enter" if self.active_input == ActiveInput::Editor => {
                    // Toggles the task on the line; off a task, opens the link
                    // under the caret.
                    if self.doc.editor.toggle_task_at_cursor() {
                        self.after_editor_edit(cx);
                    } else {
                        self.open_link_at_caret(cx);
                    }
                    return;
                }
                "." if self.active_input == ActiveInput::Editor => {
                    self.spelling_suggestions_at_caret(cx);
                    return;
                }
                _ => {}
            }
        }

        if key == "f7" && !ctrl && self.active_input == ActiveInput::Editor {
            cx.stop_propagation();
            self.jump_to_misspelling(!shift, cx);
            return;
        }

        // Next and previous match, and the search options, from the editor
        // as well as the find fields.
        if self.find_open && !ctrl {
            let toggle = match key {
                "c" if ks.modifiers.alt => Some(FindToggle::Case),
                "w" if ks.modifiers.alt => Some(FindToggle::WholeWord),
                "r" if ks.modifiers.alt => Some(FindToggle::Regex),
                _ => None,
            };
            if let Some(toggle) = toggle {
                cx.stop_propagation();
                self.toggle_find_option(toggle, cx);
                return;
            }
        }
        if key == "f3" && !ctrl {
            cx.stop_propagation();
            if !self.find_open {
                self.open_find(false, cx);
            }
            self.step_find(if shift { -1 } else { 1 }, cx);
            return;
        }

        // Find and replacement inputs
        if self.find_open && matches!(self.active_input, ActiveInput::Find | ActiveInput::Replace) {
            let in_find = self.active_input == ActiveInput::Find;
            if key == "enter" {
                cx.stop_propagation();
                match (in_find, ctrl) {
                    (true, _) => self.step_find(if shift { -1 } else { 1 }, cx),
                    (false, true) => self.replace_all_matches(cx),
                    (false, false) => self.replace_current(cx),
                }
                return;
            }
            if key == "tab" && !ctrl && self.replace_open {
                cx.stop_propagation();
                self.active_input = if in_find {
                    ActiveInput::Replace
                } else {
                    ActiveInput::Find
                };
                cx.notify();
                return;
            }
            let buffer = if in_find {
                &mut self.find_input
            } else {
                &mut self.replace_input
            };
            let before = buffer.as_str().to_owned();
            if buffer.handle_keystroke(ks, false, false, cx) != InputKeyOutcome::Ignored {
                cx.stop_propagation();
                // Moving the caret in the field leaves the selection alone.
                if in_find && self.find_input.as_str() != before {
                    self.find_query_changed();
                }
                cx.notify();
            }
            return;
        }

        // Frontmatter sidebar field input
        if let ActiveInput::FrontmatterField(idx) = self.active_input {
            if key == "tab" && !ctrl {
                cx.stop_propagation();
                let len = self.fm_buffers.len();
                if len > 0 {
                    let next = if shift {
                        (idx + len - 1) % len
                    } else {
                        (idx + 1) % len
                    };
                    self.active_input = ActiveInput::FrontmatterField(next);
                    cx.notify();
                }
                return;
            }
            if let Some((_, buf)) = self.fm_buffers.get_mut(idx) {
                let outcome = buf.handle_keystroke(ks, false, false, cx);
                if outcome == InputKeyOutcome::Submit {
                    cx.stop_propagation();
                    self.commit_fm_field(idx, cx);
                    self.active_input = ActiveInput::Editor;
                    cx.notify();
                } else if outcome != InputKeyOutcome::Ignored {
                    cx.stop_propagation();
                    self.commit_fm_field(idx, cx);
                }
            }
            return;
        }

        if self.active_input == ActiveInput::Editor && self.try_paste_image(ks, cx) {
            cx.stop_propagation();
            return;
        }

        // Main Editor input
        if self.active_input == ActiveInput::Editor
            && self.doc.editor.handle_key(ks, cx) != InputKeyOutcome::Ignored
        {
            cx.stop_propagation();
            self.after_editor_edit(cx);
        }
    }

    /// A left press in the editor places the caret, or selects the word
    /// (double click) or line (triple click) there, and a drag from it
    /// selects. A press on selected text instead starts dragging that text.
    fn on_editor_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Ctrl+click opens a link instead of placing the caret.
        if event.modifiers.control
            && event.click_count == 1
            && self.ctrl_click_link(event.position, window, cx)
        {
            return;
        }
        window.focus(&self.focus_handle);
        self.active_input = ActiveInput::Editor;
        self.doc.editor.press(event);
        self.start_drag_ticker(window, cx);
        cx.notify();
    }

    /// Whether a mouse drag (in the editor or a field) is going on.
    fn dragging(&self) -> bool {
        self.mouse_drag.is_some() || self.doc.editor.is_dragging()
    }

    /// A middle click in the editor pastes the primary selection where it
    /// was clicked.
    fn on_editor_middle_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.active_input = ActiveInput::Editor;
        cx.notify();
        if self.dragging() {
            return;
        }
        // Read it before the click collapses a selection it may hold.
        let Some(text) = TextBuffer::primary_text(cx).filter(|t| !t.is_empty()) else {
            return;
        };
        self.doc.editor.paste_at(event.position, &text);
        self.after_editor_edit(cx);
    }

    /// A left press in a one-line field (Find, the Command Palette, a
    /// frontmatter field): focuses it and places the caret, or selects a word
    /// (double click) or everything (triple click), and a drag from it
    /// selects.
    fn on_field_mouse_down(
        &mut self,
        input: ActiveInput,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.active_input = input;
        let unit = SelectUnit::for_click_count(event.click_count);
        let shift = event.modifiers.shift && unit == SelectUnit::Char;
        if let Some(buf) = self.input_buffer_mut(input) {
            let idx = buf
                .index_for_point(event.position)
                .unwrap_or(buf.as_str().len());
            let origin = buf.click_select(idx, unit, shift);
            self.mouse_drag = Some(FieldDrag {
                input,
                unit,
                origin,
            });
        }
        cx.notify();
    }

    /// A middle click in a one-line field pastes the primary selection where
    /// it was clicked.
    fn on_field_middle_down(
        &mut self,
        input: ActiveInput,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.active_input = input;
        cx.notify();
        if self.dragging() {
            return;
        }
        let Some(text) = TextBuffer::primary_text(cx).filter(|t| !t.is_empty()) else {
            return;
        };
        let Some(buf) = self.input_buffer_mut(input) else {
            return;
        };
        let idx = buf
            .index_for_point(event.position)
            .unwrap_or(buf.as_str().len());
        buf.place_cursor(idx, false);
        buf.paste_text(&text, false);
        match input {
            ActiveInput::Editor => self.after_editor_edit(cx),
            ActiveInput::Find => self.find_query_changed(),
            ActiveInput::Replace => cx.notify(),
            ActiveInput::Palette => self.palette_selected = 0,
            ActiveInput::FrontmatterField(idx) => self.commit_fm_field(idx, cx),
            ActiveInput::Panel(panel) => self.panel_input_edited(panel, cx),
        }
    }

    /// Mouse handling for the box around a one-line field.
    fn field_mouse_handlers(&self, d: Div, input: ActiveInput, cx: &mut Context<Self>) -> Div {
        d.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event, window, cx| {
                this.on_field_mouse_down(input, event, window, cx)
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, event, window, cx| {
                this.on_field_middle_down(input, event, window, cx)
            }),
        )
    }

    /// Ticks through an editor drag (see [`Self::drag_tick`]) until it ends.
    fn start_drag_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drag_ticker = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(DRAG_TICK).await;
                let going = this
                    .update_in(cx, |this, window, cx| this.drag_tick(window, cx))
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        }));
    }

    /// One tick of an editor drag ([`filament_ui::MarkdownEditor::drag_tick`]).
    /// Returns whether the drag goes on.
    fn drag_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.doc.editor.is_dragging() {
            return false;
        }
        let copy = window.modifiers().control;
        if self.doc.editor.drag_tick(window.mouse_position(), copy) {
            cx.notify();
        }
        true
    }

    /// Follows the pointer through a drag.
    fn drag_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pos = window.mouse_position();
        if let Some(FieldDrag {
            input,
            unit,
            origin,
        }) = self.mouse_drag.clone()
        {
            if let Some(buf) = self.input_buffer_mut(input)
                && let Some(idx) = buf.index_for_point(pos)
                && buf.drag_select(&origin, idx, unit)
            {
                // Scrolls a long field along with the selection.
                buf.request_reveal();
                cx.notify();
            }
        } else if self.doc.editor.drag_to(pos, window.modifiers().control) {
            cx.notify();
        }
    }

    fn on_drag_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button == Some(MouseButton::Left) {
            self.drag_update(window, cx);
        } else {
            // The button came up where this window could not see it.
            self.end_mouse_drag(None, cx);
        }
    }

    /// Ends a drag: `release` holds whether Ctrl was down when the button
    /// came up, and is `None` when the drag was abandoned, which drops no
    /// text.
    fn end_mouse_drag(&mut self, release: Option<bool>, cx: &mut Context<Self>) {
        self.drag_ticker = None;
        if self.mouse_drag.take().is_some() {
            self.publish_primary(cx);
        }
        match self.doc.editor.end_drag(release) {
            DragEnd::Selected => self.publish_primary(cx),
            DragEnd::Moved => {
                self.after_editor_edit(cx);
                self.publish_primary(cx);
            }
            DragEnd::Clicked | DragEnd::None => {}
        }
        cx.notify();
    }

    /// Escape while dragging text puts it back: nothing moves, and the rest
    /// of the press does nothing.
    fn cancel_text_drag(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.doc.editor.cancel_text_drag() {
            return false;
        }
        self.drag_ticker = None;
        cx.notify();
        true
    }

    /// Follows a drag that began in a text area anywhere in the window (and
    /// past its edges), which elements' own handlers lose sight of once the
    /// pointer leaves them, and shows the drag's cursor everywhere.
    fn render_drag_tracker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cursor = if self.mouse_drag.is_some() {
            Some(CursorStyle::IBeam)
        } else {
            self.doc.editor.drag_cursor()
        };
        let entity = cx.entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if let Some(style) = cursor {
                    window.set_window_cursor_style(style);
                }
                let this = entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && this.read(cx).dragging() {
                        this.update(cx, |this, cx| this.on_drag_mouse_move(event, window, cx));
                    }
                });
                let this = entity;
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && this.read(cx).dragging()
                    {
                        let copy = event.modifiers.control;
                        this.update(cx, |this, cx| this.end_mouse_drag(Some(copy), cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// The text buffer behind `input`.
    fn input_buffer(&self, input: ActiveInput) -> Option<&TextBuffer> {
        match input {
            ActiveInput::Editor => Some(&self.doc.editor.buffer),
            ActiveInput::Find => Some(&self.find_input),
            ActiveInput::Replace => Some(&self.replace_input),
            ActiveInput::Palette => Some(&self.palette_input),
            ActiveInput::FrontmatterField(i) => self.fm_buffers.get(i).map(|(_, b)| b),
            ActiveInput::Panel(panel) => self.panel_buffer(panel),
        }
    }

    fn input_buffer_mut(&mut self, input: ActiveInput) -> Option<&mut TextBuffer> {
        match input {
            ActiveInput::Editor => Some(&mut self.doc.editor.buffer),
            ActiveInput::Find => Some(&mut self.find_input),
            ActiveInput::Replace => Some(&mut self.replace_input),
            ActiveInput::Palette => Some(&mut self.palette_input),
            ActiveInput::FrontmatterField(i) => self.fm_buffers.get_mut(i).map(|(_, b)| b),
            ActiveInput::Panel(panel) => self.panel_buffer_mut(panel),
        }
    }

    fn active_buffer_mut(&mut self) -> Option<&mut TextBuffer> {
        if self.confirm.is_some() {
            return None;
        }
        self.input_buffer_mut(self.active_input)
    }

    fn active_buffer(&self) -> Option<&TextBuffer> {
        if self.confirm.is_some() {
            return None;
        }
        self.input_buffer(self.active_input)
    }

    fn render_top_bar(
        &self,
        theme: &FilamentTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_csd = matches!(window.window_decorations(), Decorations::Client { .. });
        let is_maximized = window.is_maximized();
        let dirty = self.is_dirty();
        let status = self.doc.save_status();

        let title = self.doc.file_name();
        // The containing folder, since several open files may share a name.
        let title_folder = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());

        let left_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .pl(px(10.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                fl_icon_button(
                    "btn-sidebar",
                    Icon::Sidebar,
                    "Toggle sidebar",
                    Some("Ctrl+\\".into()),
                    if self.sidebar_open {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    },
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.run_palette_action(PaletteAction::ToggleSidebar, cx);
                })),
            )
            .child(
                fl_icon_button(
                    "btn-new",
                    Icon::Plus,
                    "New document",
                    Some("Ctrl+N".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.new_document(cx))),
            )
            .child(
                fl_icon_button(
                    "btn-open",
                    Icon::Folder,
                    "Open file",
                    Some("Ctrl+O".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_file_dialog(cx))),
            )
            .child(
                fl_button_with_icon(
                    "btn-save",
                    Icon::Compose,
                    status.button_label(),
                    None,
                    if status.needs_attention() {
                        ButtonVariant::Signal
                    } else {
                        ButtonVariant::Ghost
                    },
                    theme,
                )
                .tooltip(fl_tooltip("Save document", Some("Ctrl+S".into()), theme))
                .on_click(cx.listener(|this, _, _, cx| this.save_current(cx))),
            );

        let center_title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .px(px(12.0))
            .child(fl_status_square(
                if dirty {
                    StatusKind::Warning
                } else {
                    StatusKind::Idle
                },
                theme,
            ))
            .child(
                div()
                    .text_size(theme.sz(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.ink)
                    .truncate()
                    .child(title),
            )
            .when_some(title_folder, |d, folder| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_size(theme.sz(12.0))
                        .text_color(theme.mute)
                        .child(folder),
                )
            });

        let mut right_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .when(!is_csd, |d| d.pr(px(10.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                fl_icon_button(
                    "btn-frontmatter",
                    Icon::Code,
                    "Frontmatter inspector",
                    Some("Ctrl+Shift+M".into()),
                    if self.frontmatter_pane_open {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    },
                    if self.doc.hugo_site.is_some() {
                        Some(theme.sig)
                    } else {
                        None
                    },
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.run_palette_action(PaletteAction::ToggleFrontmatterPane, cx);
                })),
            )
            .child(
                fl_icon_button(
                    "btn-find",
                    Icon::Search,
                    "Find in document",
                    Some("Ctrl+F".into()),
                    if self.find_open {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    },
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.run_palette_action(PaletteAction::ToggleFind, cx);
                })),
            )
            .child(
                fl_square_button(
                    "btn-theme",
                    match self.theme_pref {
                        ThemePreference::System => system_theme_glyph(theme),
                        ThemePreference::Light => {
                            fl_icon(Icon::Sun, theme.sf(ICON_SIZE), theme.mute)
                        }
                        ThemePreference::Dark => {
                            fl_icon(Icon::Moon, theme.sf(ICON_SIZE), theme.mute)
                        }
                    },
                    ButtonVariant::Ghost,
                    theme,
                )
                .tooltip(fl_tooltip(
                    format!(
                        "Theme: {}. Click for {}",
                        theme_label(self.theme_pref, self.theme_mode),
                        next_theme_preference(self.theme_pref).label()
                    ),
                    Some("Ctrl+Shift+T".into()),
                    theme,
                ))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx))),
            )
            .child(
                fl_icon_button(
                    "btn-palette",
                    Icon::Command,
                    "Command palette",
                    Some("Ctrl+K".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.palette_open = true;
                    this.palette_input.clear();
                    this.palette_selected = 0;
                    this.active_input = ActiveInput::Palette;
                    cx.notify();
                })),
            );

        if is_csd {
            right_cluster = right_cluster.child(fl_window_controls(
                theme,
                is_maximized,
                cx.listener(|this, _, window, cx| {
                    if this.window_close_allowed(cx) {
                        window.remove_window();
                    }
                }),
            ));
        }

        div()
            .id("top-bar")
            .w_full()
            .h(theme.sp(44.0))
            .flex_shrink_0()
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .when(is_csd, |d| {
                // Touch drags on a window-drag area move the window.
                d.window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |event, window, _| {
                        if event.click_count == 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    })
            })
            .child(left_cluster)
            .child(center_title)
            .child(right_cluster)
            .into_any_element()
    }

    fn render_sidebar(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        if self.file_search.open {
            return self.render_search_panel(theme, cx);
        }
        let active_line = self
            .doc
            .editor
            .line_index_for_byte(self.doc.editor.buffer.cursor());

        // Find the most recent outline heading at or above active_line
        let active_outline_idx = self
            .doc
            .editor
            .doc
            .outline
            .iter()
            .rposition(|item| item.line_index <= active_line);

        let mut outline_list = div().flex().flex_col().gap(px(2.0));
        if self.doc.editor.doc.outline.is_empty() {
            outline_list = outline_list.child(
                div()
                    .px(px(12.0))
                    .py(px(6.0))
                    .text_size(theme.sz(12.0))
                    .text_color(theme.mute)
                    .child("No headings yet"),
            );
        } else {
            for (idx, item) in self.doc.editor.doc.outline.iter().enumerate() {
                let is_active = active_outline_idx == Some(idx);
                let line_idx = item.line_index;
                let indent = px(12.0 + (item.level.saturating_sub(1) as f32) * 12.0);
                outline_list = outline_list.child(
                    div()
                        .id(("outline-item", idx))
                        .w_full()
                        .pl(indent)
                        .pr(px(10.0))
                        .py(px(5.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .when(is_active, |d| {
                            d.bg(theme.selected).border_l_2().border_color(theme.sig)
                        })
                        .hover(|s| {
                            s.bg(if is_active {
                                theme.selected
                            } else {
                                theme.hover
                            })
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.focus_handle);
                            this.active_input = ActiveInput::Editor;
                            this.doc.editor.jump_to_line(line_idx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(theme.sz(10.5))
                                .text_color(if is_active { theme.sig } else { theme.mute })
                                .flex_shrink_0()
                                .child(format!("H{}", item.level)),
                        )
                        .child(
                            div()
                                .text_size(theme.sz(12.5))
                                .text_color(if is_active { theme.ink } else { theme.mute })
                                .font_weight(if is_active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .truncate()
                                .child(item.title.clone()),
                        ),
                );
            }
        }

        let section_header = |title: String| {
            div()
                .px(px(12.0))
                .pt(px(12.0))
                .pb(px(6.0))
                .text_size(theme.sz(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.mute)
                .child(title)
        };
        let divider = || div().w_full().h(px(1.0)).my(px(10.0)).bg(theme.line);

        let folders_heading = if self.roots.is_empty() && self.implicit_root.is_some() {
            "FOLDER"
        } else {
            "FOLDERS"
        };

        let mut content = div()
            .id("sidebar-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .flex()
            .flex_col()
            .pb(px(16.0))
            .child(section_header("OUTLINE".to_string()))
            .child(outline_list)
            .child(divider())
            .child(section_header(format!("OPEN · {}", self.doc_order.len())))
            .child(self.render_open_docs(theme, cx))
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .pr(px(8.0))
                    .child(section_header(folders_heading.to_string()))
                    .child(
                        fl_icon_button_untipped(
                            "btn-open-folder",
                            Icon::Plus,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .tooltip(fl_tooltip("Add folder", Some("Ctrl+Shift+O".into()), theme))
                        .on_click(cx.listener(|this, _, _, cx| this.open_folder_dialog(cx))),
                    ),
            )
            .child(self.render_folders(theme, cx));

        if self.roots.is_empty() && !self.config.recent_files.is_empty() {
            content = content
                .child(divider())
                .child(section_header("RECENT FILES".to_string()))
                .child(self.render_recent_files(theme, cx));
        }

        div()
            .w(theme.sp(244.0))
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .flex_shrink_0()
            .bg(theme.surf)
            .border_r_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .child(fl_yscroll_overlay(&self.sidebar_scroll, theme, "sidebar-sb", content).flex_1())
            .into_any_element()
    }

    fn toggle_root_expanded(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if let Some(root) = self.root_mut(dir) {
            root.expanded = !root.expanded;
            cx.notify();
        }
    }

    fn toggle_dir_expanded(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !self.expanded_dirs.remove(&dir) {
            self.expanded_dirs.insert(dir);
        }
        cx.notify();
    }

    /// A muted one-line note inside a sidebar section.
    fn sidebar_hint(text: impl Into<SharedString>, indent: f32, theme: &FilamentTheme) -> Div {
        div()
            .pl(px(indent))
            .pr(px(10.0))
            .py(px(5.0))
            .text_size(theme.sz(12.0))
            .text_color(theme.mute)
            .child(text.into())
    }

    /// A close (×) control for a sidebar row, `hit` pixels square. It is
    /// drawn at `rest_opacity` (0 to show only while its row is hovered) and
    /// fully while the row is hovered.
    fn row_close_button(
        id: impl Into<gpui::ElementId>,
        group: SharedString,
        hit: f32,
        rest_opacity: f32,
        theme: &FilamentTheme,
    ) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .w(px(hit))
            .h(px(hit))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .opacity(rest_opacity)
            .group_hover(group, |s| s.opacity(1.0))
            .hover(|s| s.bg(theme.hover))
            .child(fl_icon(Icon::Close, 10.0, theme.mute))
    }

    fn render_open_docs(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let docs = self.ordered_docs();
        let paths: Vec<Option<&Path>> = docs.iter().map(|d| d.path.as_deref()).collect();
        let details = disambiguators(&paths);
        let mut list = div().flex().flex_col().gap(px(1.0));
        for (idx, (doc, detail)) in docs.iter().zip(details).enumerate() {
            let id = doc.id;
            let is_active = id == self.doc.id;
            let deleted = doc.disk == DiskState::Deleted;
            let group = SharedString::from(format!("open-doc-{idx}"));
            let tooltip = doc
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Not saved yet".to_string());
            list = list.child(
                div()
                    .id(("open-doc", idx))
                    .group(group.clone())
                    .w_full()
                    .pl(px(12.0))
                    .pr(px(2.0))
                    .h(px(OPEN_DOC_ROW_HEIGHT))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| this.close_doc(id, cx)),
                    )
                    .when(is_active, |d| {
                        d.bg(theme.selected).border_l_2().border_color(theme.sig)
                    })
                    .hover(|s| {
                        s.bg(if is_active {
                            theme.selected
                        } else {
                            theme.hover
                        })
                    })
                    .tooltip(fl_tooltip(tooltip, None, theme))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus_handle);
                        this.activate_doc(id, cx);
                    }))
                    .child(if doc.needs_save() {
                        fl_status_square(StatusKind::Warning, theme).flex_shrink_0()
                    } else {
                        fl_status_square(StatusKind::Idle, theme)
                            .flex_shrink_0()
                            .opacity(0.0)
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w_full()
                                    .text_size(theme.sz(12.5))
                                    .text_color(if is_active { theme.ink } else { theme.mute })
                                    .when(deleted, |d| d.line_through())
                                    .truncate()
                                    .child(doc.file_name()),
                            )
                            .when_some(detail, |d, detail| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .text_size(theme.sz(11.0))
                                        .text_color(theme.mute)
                                        .truncate()
                                        .child(detail),
                                )
                            }),
                    )
                    .child(
                        Self::row_close_button(
                            ("open-doc-close", idx),
                            group,
                            OPEN_DOC_ROW_HEIGHT,
                            if is_active { 1.0 } else { 0.6 },
                            theme,
                        )
                        .tooltip(fl_tooltip("Close document", Some("Ctrl+W".into()), theme))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_doc(id, cx);
                        })),
                    ),
            );
        }
        list
    }

    fn render_folders(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        const CHEVRON: f32 = 14.0;
        const STEP: f32 = 12.0;
        let open_paths: HashSet<&Path> =
            self.all_docs().filter_map(|d| d.path.as_deref()).collect();
        let mut col = div().flex().flex_col().gap(px(1.0));

        if self.roots.is_empty() && self.implicit_root.is_none() {
            return col.child(Self::sidebar_hint(
                "Add a folder, or drop one on the window",
                12.0,
                theme,
            ));
        }

        let chevron = |expanded: bool| {
            div()
                .w(px(CHEVRON))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(fl_icon(
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    10.0,
                    theme.mute,
                ))
        };

        let mut row_id = 0usize;
        for (root_idx, root) in self.all_roots().enumerate() {
            let removable = root_idx < self.roots.len();
            let group = SharedString::from(format!("root-{root_idx}"));
            let root_path = root.path.clone();
            let remove_path = root.path.clone();
            col = col.child(
                div()
                    .id(("folder-root", root_idx))
                    .group(group.clone())
                    .w_full()
                    .pl(px(8.0))
                    .pr(px(6.0))
                    .py(px(4.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover))
                    .tooltip(fl_tooltip(root.path.display().to_string(), None, theme))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_root_expanded(&root_path, cx);
                    }))
                    .map(|d| self.tree_row_hooks(d, TreeTarget::Root(root.path.clone()), theme, cx))
                    .child(chevron(root.expanded))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.sz(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink)
                            .truncate()
                            .child(root.name()),
                    )
                    .when(removable, |d| {
                        d.child(
                            Self::row_close_button(
                                ("folder-remove", root_idx),
                                group,
                                18.0,
                                0.0,
                                theme,
                            )
                            .tooltip(fl_tooltip("Remove folder from sidebar", None, theme))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_root(&remove_path, cx);
                                },
                            )),
                        )
                    }),
            );
            if !root.expanded {
                continue;
            }
            let base = 8.0 + CHEVRON + 4.0;
            col = col.children(self.render_new_name_field(&root.path, base, theme, cx));
            if !root.scanned {
                col = col.child(Self::sidebar_hint("Scanning…", base, theme));
                continue;
            }
            if root.scan.missing {
                col = col.child(Self::sidebar_hint("Folder not found", base, theme));
                continue;
            }
            if root.scan.entries.is_empty() {
                col = col.child(Self::sidebar_hint("No Markdown files", base, theme));
            }

            // Skip the contents of collapsed folders.
            let mut collapsed_at: Option<usize> = None;
            for entry in &root.scan.entries {
                if let Some(depth) = collapsed_at {
                    if entry.depth > depth {
                        continue;
                    }
                    collapsed_at = None;
                }
                let indent = base + entry.depth as f32 * STEP;
                let name = display_name(&entry.path);
                let path = entry.path.clone();
                row_id += 1;
                if entry.is_dir {
                    let expanded = self.expanded_dirs.contains(&entry.path);
                    if !expanded {
                        collapsed_at = Some(entry.depth);
                    }
                    let target = TreeTarget::Dir(entry.path.clone());
                    col = col.child(
                        div()
                            .id(("tree-dir", row_id))
                            .map(|d| self.tree_row_hooks(d, target, theme, cx))
                            .w_full()
                            .pl(px(indent - CHEVRON - 2.0))
                            .pr(px(10.0))
                            .py(px(4.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_dir_expanded(path.clone(), cx);
                            }))
                            .child(chevron(expanded))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(theme.sz(12.5))
                                    .text_color(theme.mute)
                                    .truncate()
                                    .child(name),
                            ),
                    );
                    let row_indent = indent - CHEVRON - 2.0;
                    col = col
                        .children(self.render_rename_field(&entry.path, row_indent, theme, cx))
                        .children(self.render_new_name_field(
                            &entry.path,
                            indent + STEP,
                            theme,
                            cx,
                        ));
                } else {
                    let is_current = self.doc.path.as_deref() == Some(entry.path.as_path());
                    let is_open = open_paths.contains(entry.path.as_path());
                    let target = TreeTarget::File(entry.path.clone());
                    col = col.child(
                        div()
                            .id(("tree-file", row_id))
                            .map(|d| self.tree_row_hooks(d, target, theme, cx))
                            .w_full()
                            .pl(px(indent))
                            .pr(px(10.0))
                            .py(px(4.0))
                            .cursor_pointer()
                            .when(is_current, |d| {
                                d.bg(theme.selected).border_l_2().border_color(theme.sig)
                            })
                            .hover(|s| {
                                s.bg(if is_current {
                                    theme.selected
                                } else {
                                    theme.hover
                                })
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus_handle);
                                this.open_path(path.clone(), cx);
                            }))
                            .child(
                                div()
                                    .text_size(theme.sz(12.5))
                                    .text_color(if is_current || is_open {
                                        theme.ink
                                    } else {
                                        theme.mute
                                    })
                                    .truncate()
                                    .child(name),
                            ),
                    );
                    col = col.children(self.render_rename_field(&entry.path, indent, theme, cx));
                }
            }
            if root.scan.truncated {
                col = col.child(Self::sidebar_hint(
                    "Some folders not shown: too many files",
                    base,
                    theme,
                ));
            }
        }
        col
    }

    fn render_recent_files(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let mut list = div().flex().flex_col().gap(px(1.0));
        for (idx, path) in self.config.recent_files.iter().enumerate() {
            let is_current = self.doc.path.as_ref() == Some(path);
            let path_clone = path.clone();
            let folder = path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned());
            list = list.child(
                div()
                    .id(("recent-file", idx))
                    .w_full()
                    .px(px(12.0))
                    .py(px(4.0))
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .when(is_current, |d| {
                        d.bg(theme.selected).border_l_2().border_color(theme.sig)
                    })
                    .hover(|s| {
                        s.bg(if is_current {
                            theme.selected
                        } else {
                            theme.hover
                        })
                    })
                    .tooltip(fl_tooltip(path.display().to_string(), None, theme))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus_handle);
                        this.open_path(path_clone.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w_full()
                            .text_size(theme.sz(12.5))
                            .text_color(if is_current { theme.ink } else { theme.mute })
                            .truncate()
                            .child(display_name(path)),
                    )
                    .when_some(folder, |d, folder| {
                        d.child(
                            div()
                                .min_w_0()
                                .text_size(theme.sz(11.0))
                                .text_color(theme.mute)
                                .truncate()
                                .child(folder),
                        )
                    }),
            );
        }
        list
    }

    /// A toggle in the find bar: lit while the option is on.
    fn find_toggle(
        id: &'static str,
        label: impl IntoElement,
        (tip, kbd): (&'static str, &'static str),
        option: FindToggle,
        on: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .w(theme.sp(32.0))
            .h(theme.sp(32.0))
            .border_1()
            .border_color(if on { theme.sig } else { theme.line2 })
            .bg(if on { theme.selected } else { theme.surf })
            .text_size(theme.sz(12.5))
            .font_family(FONT_MONO)
            .text_color(if on { theme.ink } else { theme.mute })
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover))
            .fl_focusable(theme)
            .tooltip(fl_tooltip(tip, Some(kbd.into()), theme))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_find_option(option, cx)))
            .child(label)
            .into_any_element()
    }

    /// The box around the find or replacement field.
    fn find_field(
        &self,
        input: ActiveInput,
        placeholder: &'static str,
        invalid: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let (buffer, focused) = match input {
            ActiveInput::Replace => (&self.replace_input, self.active_input == input),
            _ => (&self.find_input, self.active_input == input),
        };
        div()
            .flex_1()
            .min_w(px(80.0))
            .max_w(px(340.0))
            .h(theme.sp(32.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .bg(theme.bg)
            .fl_field_edge(FieldState::focused(focused).error(invalid), theme)
            .cursor(CursorStyle::IBeam)
            .map(|d| self.field_mouse_handlers(d, input, cx))
            .child(div().flex_1().min_w_0().child(buffer.render_content(
                placeholder,
                focused,
                false,
                false,
                13.0,
                18.0,
                theme,
            )))
            // Not colour alone: the mark says the pattern is wrong, and the find bar
            // says why.
            .when(invalid, |d| d.child(filament_ui::fl_error_mark(theme)))
    }

    fn render_find_bar(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let has_query = !self.find_input.is_empty();
        let (status, status_color) = if let Some(err) = &self.find_error {
            (err.clone(), theme.danger)
        } else if let Some(done) = &self.find_status {
            (done.clone(), theme.ink)
        } else if !has_query {
            (String::new(), theme.mute)
        } else if self.find_matches.is_empty() {
            ("No results".to_string(), theme.mute)
        } else {
            (
                format!("{} of {}", self.find_index + 1, self.find_matches.len()),
                theme.mute,
            )
        };
        let can_step = !self.find_matches.is_empty();
        let can_replace = can_step && self.find_error.is_none();

        let find_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(
                fl_icon_button(
                    "find-replace-toggle",
                    if self.replace_open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    if self.replace_open {
                        "Hide replace"
                    } else {
                        "Show replace"
                    },
                    Some("Ctrl+H".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.replace_open = !this.replace_open;
                    cx.notify();
                })),
            )
            .child(self.find_field(
                ActiveInput::Find,
                "Find in document…",
                self.find_error.is_some(),
                theme,
                cx,
            ))
            .child(Self::find_toggle(
                "find-case",
                "Aa",
                ("Match case", "Alt+C"),
                FindToggle::Case,
                self.find_case_sensitive,
                theme,
                cx,
            ))
            .child(Self::find_toggle(
                "find-word",
                div().underline().child("ab"),
                ("Match whole word", "Alt+W"),
                FindToggle::WholeWord,
                self.find_whole_word,
                theme,
                cx,
            ))
            .child(Self::find_toggle(
                "find-regex",
                ".*",
                ("Use regular expression", "Alt+R"),
                FindToggle::Regex,
                self.find_regex,
                theme,
                cx,
            ))
            .child(
                div()
                    .min_w(px(72.0))
                    .max_w(px(260.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(theme.sz(12.0))
                    .font_family(FONT_MONO)
                    .text_color(status_color)
                    .child(status),
            )
            .child(
                fl_icon_button(
                    "find-prev",
                    Icon::ChevronUp,
                    "Previous match",
                    Some("Shift+Enter".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .fl_disabled(!can_step)
                .on_click(cx.listener(|this, _, _, cx| this.step_find(-1, cx))),
            )
            .child(
                fl_icon_button(
                    "find-next",
                    Icon::ChevronDown,
                    "Next match",
                    Some("Enter".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .fl_disabled(!can_step)
                .on_click(cx.listener(|this, _, _, cx| this.step_find(1, cx))),
            )
            .child(
                fl_icon_button(
                    "find-close",
                    Icon::Close,
                    "Close",
                    Some("Esc".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.find_open = false;
                    this.active_input = ActiveInput::Editor;
                    cx.notify();
                })),
            );

        let replace_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            // Lines the field up under the find field, past the chevron.
            .pl(theme.sp(38.0))
            .child(self.find_field(ActiveInput::Replace, "Replace with…", false, theme, cx))
            .child(
                fl_button(
                    "replace-one",
                    "Replace",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .when(!can_replace, |d| d.opacity(0.4))
                .tooltip(fl_tooltip(
                    "Replace this match",
                    Some("Enter".into()),
                    theme,
                ))
                .on_click(cx.listener(|this, _, _, cx| this.replace_current(cx))),
            )
            .child(
                fl_button(
                    "replace-all",
                    "Replace all",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .when(!can_replace, |d| d.opacity(0.4))
                .tooltip(fl_tooltip(
                    "Replace every match",
                    Some("Ctrl+Enter".into()),
                    theme,
                ))
                .on_click(cx.listener(|this, _, _, cx| this.replace_all_matches(cx))),
            );

        div()
            .w_full()
            .px(px(12.0))
            .py(px(8.0))
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(find_row)
            .when(self.replace_open, |d| d.child(replace_row))
            .into_any_element()
    }

    fn render_status_bar(&self, theme: &FilamentTheme) -> AnyElement {
        let (ln, col) = line_col_at(
            self.doc.editor.buffer.as_str(),
            self.doc.editor.buffer.cursor(),
        );
        let st = self.doc.editor.stats;
        let status = self.doc.save_status();

        let left_text = if let Some(msg) = self.active_notice() {
            msg.to_string()
        } else {
            let place = match self.doc.path {
                Some(ref p) => p.display().to_string(),
                None => "Scratchpad".to_string(),
            };
            match status.phrase() {
                Some(phrase) => format!("{place} · {phrase}"),
                None => place,
            }
        };

        let right_text = format!(
            "{}{}Ln {ln}, Col {col}   ·   {} words   ·   {} chars   ·   ~{} min   ·   {}%",
            if let Some(ref site) = self.doc.hugo_site {
                format!("HUGO: {}   ·   ", site.name)
            } else {
                String::new()
            },
            match self.active_spell() {
                Some(checker) => format!("{}   ·   ", checker.language()),
                None => String::new(),
            },
            st.words,
            st.chars,
            st.reading_minutes,
            self.zoom_percent
        );

        div()
            .w_full()
            .h(theme.sp(28.0))
            .flex_shrink_0()
            .bg(theme.surf)
            .border_t_1()
            .border_color(theme.line)
            .px(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(fl_status_square(
                        match status {
                            SaveStatus::Saved => StatusKind::Active,
                            SaveStatus::NotSaved => StatusKind::Idle,
                            _ => StatusKind::Warning,
                        },
                        theme,
                    ))
                    .child(
                        div()
                            .text_size(theme.sz(11.5))
                            .text_color(theme.mute)
                            .truncate()
                            .child(left_text),
                    ),
            )
            .child(
                div()
                    .font_family(FONT_MONO)
                    .text_size(theme.sz(11.0))
                    .text_color(theme.mute)
                    // At 13px the counts outgrow a narrow window; they end in an
                    // ellipsis rather than spill past its edge.
                    .min_w_0()
                    .truncate()
                    .child(right_text),
            )
            .into_any_element()
    }

    /// The bordered one-line input box for frontmatter field `idx`.
    fn fm_field_input(
        &self,
        idx: usize,
        buf: &TextBuffer,
        placeholder: &str,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let input = ActiveInput::FrontmatterField(idx);
        let is_focused = self.active_input == input;
        div()
            .px(px(8.0))
            .py(px(6.0))
            .bg(theme.bg)
            .fl_field_edge(FieldState::focused(is_focused), theme)
            .cursor(CursorStyle::IBeam)
            .map(|d| self.field_mouse_handlers(d, input, cx))
            .child(buf.render_content(placeholder, is_focused, false, false, 12.5, 18.0, theme))
    }

    fn render_frontmatter_pane(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div()
            .id("fm-scroll")
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(14.0))
            .pb(px(28.0));

        // Header + Hugo badge
        let mut header_badges = div().flex().flex_row().items_center().gap(px(6.0));
        if let Some(ref site) = self.doc.hugo_site {
            header_badges =
                header_badges.child(fl_chip(format!("Hugo · {}", site.name), true, theme));
        }
        if let Some(ref fm) = self.doc.editor.doc.frontmatter {
            header_badges = header_badges.child(fl_chip(fm.format.label(), false, theme));
        }

        body = body
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.sz(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.mute)
                            .child("FRONTMATTER"),
                    )
                    .child(
                        fl_icon_button_untipped(
                            "fm-pane-close",
                            Icon::Close,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run_palette_action(PaletteAction::ToggleFrontmatterPane, cx);
                        })),
                    ),
            )
            .child(header_badges);

        if let Some(ref fm) = self.doc.editor.doc.frontmatter {
            // Inline collapse toggle button
            body = body.child(
                div()
                    .id("fm-toggle-inline")
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .bg(theme.bg)
                    .border_1()
                    .border_color(theme.line2)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.ink).bg(theme.hover))
                    .fl_focusable(theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run_palette_action(PaletteAction::ToggleFrontmatterCollapse, cx);
                    }))
                    .child(
                        div()
                            .text_size(theme.sz(12.0))
                            .text_color(theme.mute)
                            .child(if self.doc.frontmatter_collapsed {
                                "Inline block: Collapsed"
                            } else {
                                "Inline block: Expanded"
                            }),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(11.0))
                            .text_color(theme.sig)
                            .child(if self.doc.frontmatter_collapsed {
                                "Expand"
                            } else {
                                "Collapse"
                            }),
                    ),
            );

            // Render each parsed frontmatter field
            for (idx, field) in fm.fields.iter().enumerate() {
                let is_focused = self.active_input == ActiveInput::FrontmatterField(idx);
                let label = div()
                    .font_family(FONT_MONO)
                    .text_size(theme.sz(11.0))
                    .text_color(if is_focused { theme.sig } else { theme.mute })
                    .child(field.key.clone());

                match &field.value {
                    FrontmatterValue::Bool(val) => {
                        let val = *val;
                        body = body.child(
                            div()
                                .id(("fm-bool", idx))
                                .w_full()
                                .px(px(10.0))
                                .py(px(8.0))
                                .bg(theme.bg)
                                .border_1()
                                .border_color(if val { theme.sig } else { theme.line2 })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.hover))
                                .fl_focusable(theme)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_fm_bool(idx, cx);
                                }))
                                .child(label)
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(theme.sz(11.5))
                                                .text_color(if val {
                                                    theme.sig
                                                } else {
                                                    theme.mute
                                                })
                                                .child(if val { "true" } else { "false" }),
                                        )
                                        .child(fl_status_square(
                                            if val {
                                                StatusKind::Warning
                                            } else {
                                                StatusKind::Idle
                                            },
                                            theme,
                                        )),
                                ),
                        );
                    }
                    FrontmatterValue::Text(_) => {
                        if let Some((_, buf)) = self.fm_buffers.get(idx) {
                            body = body.child(
                                div().flex().flex_col().gap(px(4.0)).child(label).child(
                                    self.fm_field_input(idx, buf, "empty", theme, cx).w_full(),
                                ),
                            );
                        }
                    }
                    FrontmatterValue::Date(_) => {
                        if let Some((_, buf)) = self.fm_buffers.get(idx) {
                            let now_button = fl_button(
                                ("fm-date-now", idx),
                                "Now",
                                None,
                                ButtonVariant::Secondary,
                                theme,
                            )
                            .tooltip(fl_tooltip("Set to the current date and time", None, theme))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.set_fm_date_now(idx, cx);
                                },
                            ));
                            body = body.child(
                                div().flex().flex_col().gap(px(4.0)).child(label).child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(px(6.0))
                                        .child(
                                            self.fm_field_input(idx, buf, "YYYY-MM-DD", theme, cx)
                                                .flex_1()
                                                .min_w_0(),
                                        )
                                        .child(now_button),
                                ),
                            );
                        }
                    }
                    FrontmatterValue::List(items) => {
                        if let Some((_, buf)) = self.fm_buffers.get(idx) {
                            let mut chips = div().flex().flex_row().flex_wrap().gap(px(4.0));
                            for item in items {
                                chips = chips.child(fl_chip(item.clone(), false, theme));
                            }
                            body = body.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(label)
                                    .child(
                                        self.fm_field_input(
                                            idx,
                                            buf,
                                            "comma, separated",
                                            theme,
                                            cx,
                                        )
                                        .w_full(),
                                    )
                                    .when(!items.is_empty(), |d| d.child(chips)),
                            );
                        }
                    }
                }
            }

            // Quick-add buttons for common Hugo fields not yet present
            // A date suggestion gets the current datetime when it is added.
            let suggestions: [(&'static str, FrontmatterValue); 6] = [
                ("date", FrontmatterValue::Date(String::new())),
                ("description", FrontmatterValue::Text(String::new())),
                ("tags", FrontmatterValue::List(Vec::new())),
                ("categories", FrontmatterValue::List(Vec::new())),
                ("draft", FrontmatterValue::Bool(true)),
                ("slug", FrontmatterValue::Text(String::new())),
            ];
            let missing: Vec<(&'static str, FrontmatterValue)> = suggestions
                .into_iter()
                .filter(|(k, _)| fm.get(k).is_none())
                .collect();
            if !missing.is_empty() {
                let mut add_row = div().flex().flex_row().flex_wrap().gap(px(4.0));
                for (add_idx, (k, v)) in missing.into_iter().enumerate() {
                    add_row = add_row.child(
                        div()
                            .id(("fm-add", add_idx))
                            .px(px(7.0))
                            .py(px(3.0))
                            .bg(theme.bg)
                            .border_1()
                            .border_color(theme.line2)
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(11.0))
                            .text_color(theme.mute)
                            .cursor_pointer()
                            .hover(|s| s.border_color(theme.ink).text_color(theme.ink))
                            .fl_focusable(theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let value = match v {
                                    FrontmatterValue::Date(_) => FrontmatterValue::Date(hugo_now()),
                                    _ => v.clone(),
                                };
                                this.add_fm_field(k, value, cx);
                            }))
                            .child(format!("+ {k}")),
                    );
                }
                body = body
                    .child(div().w_full().h(px(1.0)).bg(theme.line))
                    .child(
                        div()
                            .text_size(theme.sz(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.mute)
                            .child("ADD FIELD"),
                    )
                    .child(add_row);
            }
        } else {
            // No frontmatter block yet
            body = body
                .child(
                    div()
                        .text_size(theme.sz(12.5))
                        .text_color(theme.mute)
                        .child("No TOML (+++) or YAML (---) frontmatter block at the top of this document."),
                )
                .child(
                    fl_button(
                        "btn-add-hugo-fm",
                        "Add Hugo Frontmatter",
                        None,
                        ButtonVariant::Signal,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.insert_default_frontmatter(cx);
                    })),
                );
        }

        div()
            .w(theme.sp(288.0))
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .flex_shrink_0()
            .bg(theme.surf)
            .border_l_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .child(fl_yscroll_overlay(&self.frontmatter_scroll, theme, "fm-sb", body).flex_1())
            .into_any_element()
    }

    /// The strip under the find bar that explains a disk conflict or a
    /// deleted file, with the ways out of it.
    fn render_disk_banner(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let message = match self.doc.disk {
            DiskState::Changed(_) => "This file changed on disk while you were editing it.",
            DiskState::Deleted => "This file was deleted or moved on disk.",
            DiskState::InSync | DiskState::NotCreated => return None,
        };
        let (primary, secondary) = match self.doc.disk {
            DiskState::Changed(_) => (
                fl_button(
                    "disk-reload",
                    "Reload from disk",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.reload_active_from_disk(cx))),
                fl_button(
                    "disk-overwrite",
                    "Overwrite with mine",
                    None,
                    ButtonVariant::Ghost,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.overwrite_disk_with_active(cx))),
            ),
            _ => (
                fl_button(
                    "disk-save",
                    "Save again",
                    Some("Ctrl+S".into()),
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.save_current(cx))),
                fl_button("disk-close", "Close", None, ButtonVariant::Ghost, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.close_doc(this.doc.id, cx))),
            ),
        };
        Some(
            div()
                .w_full()
                .px(px(16.0))
                .py(px(8.0))
                .bg(theme.surf)
                .border_b_1()
                .border_color(theme.line)
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(10.0))
                .child(fl_status_square(StatusKind::Warning, theme))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.0))
                        .text_size(theme.sz(13.0))
                        .text_color(theme.ink)
                        .child(message),
                )
                .child(primary)
                .child(secondary)
                .into_any_element(),
        )
    }

    fn render_confirm(
        &self,
        prompt: &ConfirmPrompt,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let unsaved: Vec<String> = match prompt.kind {
            ConfirmKind::CloseDoc(id) => self
                .doc_ref(id)
                .map(Document::short_path)
                .into_iter()
                .collect(),
            ConfirmKind::CloseWindow => self
                .ordered_docs()
                .into_iter()
                .filter(|d| d.needs_save())
                .map(Document::short_path)
                .collect(),
        };
        let title = match unsaved.as_slice() {
            [one] => format!("Save changes to {one}?"),
            many => format!("Save changes to {} documents?", many.len()),
        };
        let detail = match prompt.kind {
            ConfirmKind::CloseDoc(_) => "Your changes are lost if you close it without saving.",
            ConfirmKind::CloseWindow => {
                "Your changes are lost if you close the window without saving."
            }
        };

        let mut buttons = div().flex().flex_row().justify_end().gap(px(8.0));
        for (idx, choice) in CONFIRM_CHOICES.iter().copied().enumerate() {
            let (label, variant) = match choice {
                ConfirmChoice::Save if unsaved.len() > 1 => ("Save all", ButtonVariant::Signal),
                ConfirmChoice::Save => ("Save", ButtonVariant::Signal),
                ConfirmChoice::Discard => ("Don't save", ButtonVariant::Secondary),
                ConfirmChoice::Cancel => ("Cancel", ButtonVariant::Ghost),
            };
            let selected = idx == prompt.selected;
            buttons = buttons.child(
                div()
                    .p(px(2.0))
                    .border_1()
                    .border_color(if selected {
                        theme.sig
                    } else {
                        gpui::transparent_black()
                    })
                    .child(
                        fl_button(("confirm-choice", idx), label, None, variant, theme).on_click(
                            cx.listener(move |this, _, _, cx| this.resolve_confirm(choice, cx)),
                        ),
                    ),
            );
        }

        let mut card = fl_panel(theme, true, true)
            .w(px(460.0))
            .max_w_full()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(theme.sz(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child(title),
            )
            .child(
                div()
                    .text_size(theme.sz(13.0))
                    .text_color(theme.mute)
                    .child(detail),
            );
        if unsaved.len() > 1 {
            let mut names = div().flex().flex_col().gap(px(2.0)).py(px(2.0));
            for name in unsaved {
                names = names.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(theme.sz(12.0))
                        .text_color(theme.ink)
                        .truncate()
                        .child(name),
                );
            }
            card = card.child(names);
        }
        card = card.child(buttons).child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(6.0))
                .text_size(theme.sz(11.0))
                .text_color(theme.mute)
                .child(fl_kbd("←→", theme))
                .child("choose")
                .child(fl_kbd("Enter", theme))
                .child("confirm")
                .child(fl_kbd("Esc", theme))
                .child("cancel"),
        );

        div()
            .id("confirm-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.scrim)
            .flex()
            .flex_col()
            .items_center()
            .pt(px(120.0))
            .px(px(16.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.resolve_confirm(ConfirmChoice::Cancel, cx)),
            )
            .child(card)
            .into_any_element()
    }

    fn render_palette(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let entries = self.filtered_palette();

        let mut list = div()
            .id("palette-list")
            .w_full()
            .max_h(px(340.0))
            .overflow_y_scroll()
            .flex()
            .flex_col();

        for (idx, entry) in entries.iter().enumerate() {
            let selected = idx == self.palette_selected;
            let action = entry.action;
            list = list.child(
                div()
                    .id(("pal-row", idx))
                    .w_full()
                    .px(px(14.0))
                    .py(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(theme.selected).border_l_2().border_color(theme.sig)
                    })
                    .hover(|s| {
                        s.bg(if selected {
                            theme.selected
                        } else {
                            theme.hover
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_palette_action(action, cx);
                    }))
                    .child(
                        div()
                            .text_size(theme.sz(13.0))
                            .text_color(if selected { theme.ink } else { theme.mute })
                            .child(entry.label),
                    )
                    .when(!entry.shortcut.is_empty(), |d| {
                        d.child(fl_kbd(entry.shortcut, theme))
                    }),
            );
        }

        let card = fl_panel(theme, true, true)
            .w(px(520.0))
            .max_w_full()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(12.0))
                    .border_b_1()
                    .border_color(theme.line)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(fl_icon(Icon::Command, 14.0, theme.sig))
                    .child(
                        self.field_mouse_handlers(div().flex_1(), ActiveInput::Palette, cx)
                            .cursor(CursorStyle::IBeam)
                            .child(self.palette_input.render_content(
                                "Type a command…",
                                true,
                                false,
                                false,
                                14.0,
                                20.0,
                                theme,
                            )),
                    ),
            )
            .child(list);

        div()
            .id("palette-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.scrim)
            .flex()
            .flex_col()
            .items_center()
            .pt(px(72.0))
            .px(px(16.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.palette_open = false;
                    this.active_input = ActiveInput::Editor;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element()
    }
}

impl EntityInputHandler for EditApp {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.active_buffer_mut()?.text_for_utf16(range);
        *adjusted = Some(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.active_buffer_mut()?.selection_utf16();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.active_buffer()?.marked_utf16()
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        if let Some(buf) = self.active_buffer_mut() {
            buf.unmark();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let multiline = self.active_input == ActiveInput::Editor;
        let cleaned: String = text
            .chars()
            .filter(|c| !c.is_control() || (multiline && *c == '\n'))
            .collect();
        let Some(buf) = self.active_buffer_mut() else {
            return;
        };
        if cleaned.is_empty() && range.is_none() && buf.marked_utf16().is_none() {
            return;
        }
        buf.replace_utf16(range, &cleaned, false, None);
        match self.active_input {
            ActiveInput::Editor => self.after_editor_edit(cx),
            ActiveInput::Find => {
                // Text typed through an input method arrives here, not as
                // keystrokes.
                self.find_query_changed();
                cx.notify();
            }
            ActiveInput::Replace => cx.notify(),
            ActiveInput::Palette => {
                self.palette_selected = 0;
                cx.notify();
            }
            ActiveInput::FrontmatterField(idx) => {
                self.commit_fm_field(idx, cx);
            }
            ActiveInput::Panel(panel) => self.panel_input_edited(panel, cx),
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let multiline = self.active_input == ActiveInput::Editor;
        let cleaned: String = new_text
            .chars()
            .filter(|c| !c.is_control() || (multiline && *c == '\n'))
            .collect();
        let Some(buf) = self.active_buffer_mut() else {
            return;
        };
        buf.replace_utf16(range, &cleaned, true, new_selected_range);
        match self.active_input {
            ActiveInput::Editor => self.after_editor_edit(cx),
            ActiveInput::Find => {
                // Text still being composed is highlighted but not jumped to,
                // so the search for the committed text starts from the same
                // place.
                self.recompute_find_matches();
                cx.notify();
            }
            ActiveInput::Replace => cx.notify(),
            ActiveInput::Palette => {
                self.palette_selected = 0;
                cx.notify();
            }
            ActiveInput::FrontmatterField(idx) => {
                self.commit_fm_field(idx, cx);
            }
            ActiveInput::Panel(panel) => self.panel_input_edited(panel, cx),
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.active_input == ActiveInput::Editor {
            self.doc.editor.bounds_for_utf16(range_utf16)
        } else {
            self.active_buffer()?.bounds_for_utf16(range_utf16)
        }
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.active_input == ActiveInput::Editor {
            Some(self.doc.editor.utf16_index_for_point(point))
        } else {
            self.active_buffer()?.utf16_index_for_point(point)
        }
    }
}

impl Render for EditApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A prompt, menu or the palette gets the keys only while the window, not a
        // button tabbed to before, has focus.
        self.settle_file_ui();
        if self.palette_open
            || self.context_menu.is_some()
            || self.confirm.is_some()
            || self.file_overlay_open()
        {
            filament_ui::fl_focus_root_now(&self.focus_handle, window, cx);
        }
        let theme = FilamentTheme::from_mode(self.theme_mode).with_scale(self.zoom_scale());
        // Built first: what is under the Trash question stays out of Tab order.
        let file_overlays = self.render_file_overlays(&theme, cx);
        let _inert = filament_ui::fl_inert_scope(self.file_modal_open());
        let title = self.doc.window_title();
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        let decorations = window.window_decorations();
        let is_csd = matches!(decorations, Decorations::Client { .. });
        let is_maximized = window.is_maximized();
        let (inset_l, inset_t, inset_r, inset_b) = csd_edge_insets(decorations, is_maximized);
        let has_any_inset =
            inset_l > px(0.0) || inset_t > px(0.0) || inset_r > px(0.0) || inset_b > px(0.0);

        let weak_task = cx.entity().downgrade();
        let on_toggle_task = move |line_idx: usize, _window: &mut Window, cx: &mut gpui::App| {
            let _ = weak_task.update(cx, |this, cx| this.toggle_task_at_line(line_idx, cx));
        };
        let weak_fm = cx.entity().downgrade();
        let on_toggle_frontmatter = move |_window: &mut Window, cx: &mut gpui::App| {
            let _ = weak_fm.update(cx, |this, cx| {
                this.run_palette_action(PaletteAction::ToggleFrontmatterCollapse, cx);
            });
        };

        let active_match = if self.find_open && !self.find_matches.is_empty() {
            Some(self.find_index)
        } else {
            None
        };
        let matches_slice: &[Range<usize>] = if self.find_open {
            &self.find_matches
        } else {
            &[]
        };

        let prose_max_w = if self.focus_mode {
            px(theme.sf(680.0))
        } else {
            px(theme.sf(780.0))
        };

        let editor_lines = self.doc.editor.render_lines(
            &theme,
            RenderOptions {
                focused: self.active_input == ActiveInput::Editor && !self.palette_open,
                find_matches: matches_slice,
                active_match,
                frontmatter_collapsed: self.doc.frontmatter_collapsed,
                spell: self.active_spell(),
                hovered_link: self.hovered_link(),
                ..RenderOptions::default()
            },
            on_toggle_task,
            on_toggle_frontmatter,
        );

        let editor_scroll_body = div()
            .id("editor-scroll")
            .cursor(if self.link_hover.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            .on_hover(cx.listener(Self::on_editor_hover))
            .on_mouse_move(cx.listener(Self::on_editor_mouse_move))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_editor_mouse_down))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(Self::on_editor_middle_down),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_editor_right_down))
            // Row, not column: the prose width is then the main axis, so Taffy
            // clamps it to `max_w` *before* measuring the height. In a column,
            // the flex basis (height) was measured at the full pane width,
            // which wraps fewer rows than the final width and left the
            // scroll range short of the real content.
            .flex()
            .flex_row()
            .justify_center()
            .items_start()
            .px(px(32.0))
            .pt(px(28.0))
            .pb(px(40.0))
            .child(
                div()
                    .w_full()
                    .max_w(prose_max_w)
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .child(editor_lines),
            );

        let editor_pane = div()
            .flex_1()
            .h_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.bg)
            .flex()
            .flex_col()
            .when(self.find_open, |d| {
                d.child(self.render_find_bar(&theme, cx))
            })
            .when_some(self.render_settings_banner(&theme, cx), |d, banner| {
                d.child(banner)
            })
            .when_some(self.render_recovery_banner(&theme, cx), |d, banner| {
                d.child(banner)
            })
            .when_some(self.render_disk_banner(&theme, cx), |d, banner| {
                d.child(banner)
            })
            .child(
                fl_yscroll_overlay(
                    &self.doc.editor.scroll,
                    &theme,
                    "editor-sb",
                    editor_scroll_body,
                )
                .flex_1(),
            );

        let mut main_row = div()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_row();
        if self.sidebar_open && !self.focus_mode {
            main_row = main_row.child(self.render_sidebar(&theme, cx));
        }
        main_row = main_row.child(editor_pane);
        if self.frontmatter_pane_open && !self.focus_mode {
            main_row = main_row.child(self.render_frontmatter_pane(&theme, cx));
        }

        let ime_entity = cx.entity();
        let ime_focus = self.focus_handle.clone();

        let app_frame = div()
            .id("filament-edit-root")
            .font_family(FONT_SANS)
            .fl_focus_root(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_paths(paths.paths(), window, cx);
            }))
            .size_full()
            .relative()
            .overflow_hidden()
            .text_color(theme.ink)
            .flex()
            .flex_col()
            .when(is_csd && has_any_inset, |d| {
                d.border_1().border_color(theme.line)
            })
            .child(self.render_top_bar(&theme, window, cx))
            .child(main_row)
            .child(self.render_status_bar(&theme))
            .when_some(self.render_context_menu(&theme, cx), |d, menu| {
                d.child(menu)
            })
            .when(self.palette_open, |d| {
                d.child(self.render_palette(&theme, cx))
            })
            .when_some(self.confirm.as_ref(), |d, prompt| {
                d.child(self.render_confirm(prompt, &theme, cx))
            })
            .children(file_overlays)
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &ime_focus,
                            gpui::ElementInputHandler::new(bounds, ime_entity),
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .w(px(0.0))
                .h(px(0.0)),
            )
            .child(self.render_drag_tracker(cx));

        // Client-side window resize border (none on maximized or tiled edges).
        fl_window_resize_frame(app_frame, window)
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(menu: &ContextMenu, label: &str) -> usize {
        menu.items
            .iter()
            .position(|i| i.label.as_ref() == label)
            .unwrap_or_else(|| panic!("no {label} row"))
    }

    #[test]
    fn replace_all_is_one_undo_step() {
        let mut buf = TextBuffer::from_text("cat and cat and cat");
        let done = replace_all(buf.as_str(), "cat", "dog", FindOptions::default()).unwrap();
        let (first_old, first_new) = done.spans.first().unwrap();
        let (last_old, last_new) = done.spans.last().unwrap();
        let cursor = done.map_offset(buf.cursor());
        let anchor = done.map_offset(buf.anchor());
        buf.replace_range_undoable(
            first_old.start..last_old.end,
            &done.text[first_new.start..last_new.end],
            cursor,
            anchor,
        );
        assert_eq!(buf.as_str(), "dog and dog and dog");
        assert_eq!(done.count, 3);
        assert!(buf.undo());
        assert_eq!(buf.as_str(), "cat and cat and cat");
        assert!(!buf.can_undo());
        assert!(buf.redo());
        assert_eq!(buf.as_str(), "dog and dog and dog");
    }

    #[test]
    fn edit_rows_are_enabled_only_when_they_would_act() {
        let mut buf = TextBuffer::from_text("hello");
        let menu = ContextMenu::new(1, 0).with_editing(&buf);
        for label in ["Undo", "Redo", "Cut", "Copy", "Delete"] {
            let idx = row(&menu, label);
            assert!(menu.items[idx].disabled, "{label}");
            assert_eq!(menu.action(idx), None, "{label}");
        }
        assert_eq!(menu.action(row(&menu, "Paste")), Some(MenuAction::Paste));
        assert_eq!(
            menu.action(row(&menu, "Select all")),
            Some(MenuAction::SelectAll)
        );

        buf.select_all();
        buf.insert_str("x");
        buf.select_all();
        let menu = ContextMenu::new(1, 0).with_editing(&buf);
        assert_eq!(menu.action(row(&menu, "Undo")), Some(MenuAction::Undo));
        assert_eq!(menu.action(row(&menu, "Cut")), Some(MenuAction::Cut));
        assert_eq!(menu.action(row(&menu, "Copy")), Some(MenuAction::Copy));
        assert!(menu.items[row(&menu, "Redo")].disabled);
        // No separator leads the menu.
        assert!(!menu.items[0].separator);
    }

    #[test]
    fn spelling_rows_come_first_and_act_on_the_word() {
        let buf = TextBuffer::from_text("teh cat");
        let menu = ContextMenu::new(7, 0)
            .with_spelling(0..3, "teh".into(), vec!["the".into(), "tech".into()])
            .with_editing(&buf);
        assert_eq!(menu.action(0), Some(MenuAction::ReplaceWord("the".into())));
        assert_eq!(menu.action(1), Some(MenuAction::ReplaceWord("tech".into())));
        assert!(menu.items[2].separator);
        assert_eq!(
            menu.action(row(&menu, "Add to dictionary")),
            Some(MenuAction::AddToDictionary)
        );
        assert_eq!(
            menu.action(row(&menu, "Ignore")),
            Some(MenuAction::IgnoreWord)
        );
        assert!(row(&menu, "Ignore") < row(&menu, "Undo"));
        assert_eq!(menu.word, Some((0..3, "teh".to_string())));
        assert_eq!(menu_first_selectable(&menu.items), Some(0));

        let none = ContextMenu::new(7, 0).with_spelling(0..3, "teh".into(), Vec::new());
        assert!(none.items[0].disabled);
        assert_eq!(none.action(0), None);
        assert_eq!(menu_first_selectable(&none.items), Some(2));
    }

    #[test]
    fn link_rows_come_before_everything_else() {
        let buf = TextBuffer::from_text("[a](b)");
        let menu = ContextMenu::new(7, 0)
            .with_spelling(0..3, "teh".into(), vec!["the".into()])
            .with_link("b")
            .with_editing(&buf);
        assert_eq!(menu.items[0].label.as_ref(), "Open link");
        assert_eq!(menu.action(0), Some(MenuAction::OpenLink("b".into())));
        assert_eq!(menu.action(1), Some(MenuAction::CopyLink("b".into())));
        assert!(menu.items[2].separator);
        assert_eq!(menu.action(3), Some(MenuAction::ReplaceWord("the".into())));
        assert_eq!(menu.word, Some((0..3, "teh".to_string())));

        let plain = ContextMenu::new(7, 0).with_link("b").with_editing(&buf);
        assert_eq!(plain.items[0].label.as_ref(), "Open link");
        assert!(plain.items[2].separator);
        assert!(!plain.items[3].separator);
    }

    #[test]
    fn the_theme_button_steps_through_all_three_choices() {
        let mut pref = ThemePreference::System;
        let mut seen = Vec::new();
        for _ in 0..3 {
            pref = next_theme_preference(pref);
            seen.push(pref);
        }
        assert_eq!(
            seen,
            [
                ThemePreference::Light,
                ThemePreference::Dark,
                ThemePreference::System
            ]
        );
        assert_eq!(
            theme_notice(ThemePreference::System, ThemeMode::Dark),
            "Theme: System (Dark)"
        );
        assert_eq!(
            theme_notice(ThemePreference::Light, ThemeMode::Light),
            "Theme: Light"
        );
    }

    #[test]
    fn theme_choice_round_trips_through_the_config() {
        let dir = std::env::temp_dir().join(format!("edit-theme-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        for pref in ThemePreference::ALL {
            let mut config = EditorConfig::default();
            config.theme = pref.as_config_str().to_string();
            config.save_to(&path).unwrap();
            let again = EditorConfig::load_from(&path);
            assert_eq!(ThemePreference::from_config_str(&again.theme), pref);
        }
        // Values from older versions and hand edits still mean something.
        for (old, want) in [
            ("dark", ThemePreference::Dark),
            ("Light", ThemePreference::Light),
            ("system", ThemePreference::System),
            ("auto", ThemePreference::System),
            ("", ThemePreference::System),
        ] {
            assert_eq!(ThemePreference::from_config_str(old), want, "{old:?}");
        }
        // With no `theme` at all, the system's.
        std::fs::write(&path, "zoom_percent = 110\n").unwrap();
        let none = EditorConfig::load_from(&path);
        assert_eq!(
            ThemePreference::from_config_str(&none.theme),
            ThemePreference::System
        );
        // A config that does not parse is left alone, whatever the theme.
        std::fs::write(&path, "theme = \"dark\nzoom_percent =\n").unwrap();
        let broken = EditorConfig::load_from(&path);
        assert!(broken.load_error().is_some());
        assert!(broken.save_to(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        // The system choice follows the desktop; the others do not.
        assert_eq!(
            ThemePreference::System.resolve(WindowAppearance::Light),
            ThemeMode::Light
        );
        assert_eq!(
            ThemePreference::Dark.resolve(WindowAppearance::Light),
            ThemeMode::Dark
        );
    }
}
