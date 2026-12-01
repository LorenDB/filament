use crate::editor::MarkdownEditor;
use filament_ui::{
    BrailleField, BrailleMask, BraillePattern, ButtonVariant, DEFAULT_ZOOM_PERCENT, FONT_MONO,
    FONT_SANS, FilamentTheme, Icon, InputKeyOutcome, MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT,
    StatusKind, TextBuffer, ThemeMode, ThemePreference, ZOOM_STEP_PERCENT, canonical_key,
    clamp_zoom_percent, fl_button, fl_button_with_icon, fl_chip, fl_icon, fl_icon_button,
    fl_icon_button_untipped, fl_kbd, fl_panel, fl_status_square, fl_tooltip, fl_yscroll_overlay,
};
use gpui::{
    AnyElement, Bounds, Context, CursorStyle, Decorations, Entity, EntityInputHandler,
    ExternalPaths, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, ResizeEdge, ScrollHandle, Size,
    UTF16Selection, Window, WindowAppearance, WindowBounds, canvas, div, point, prelude::*, px,
    size,
};
use md_core::{
    EditorConfig, FrontmatterValue, HugoSite, WELCOME_MARKDOWN, default_hugo_frontmatter,
    detect_hugo_site, find_matches, indent_selection, line_col_at, serialize_frontmatter,
    smart_enter, toggle_checkbox, toggle_heading,
};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MIN_WINDOW_SIZE: (f32, f32) = (640.0, 440.0);
const RESIZE_INSET: f32 = 8.0;

pub fn csd_edge_insets(
    decorations: Decorations,
    maximized: bool,
) -> (Pixels, Pixels, Pixels, Pixels) {
    let zero = px(0.0);
    if maximized {
        return (zero, zero, zero, zero);
    }
    match decorations {
        Decorations::Server => (zero, zero, zero, zero),
        Decorations::Client { tiling } => {
            let inset = px(RESIZE_INSET);
            let edge = |tiled: bool| if tiled { zero } else { inset };
            (
                edge(tiling.left),
                edge(tiling.top),
                edge(tiling.right),
                edge(tiling.bottom),
            )
        }
    }
}

pub fn app_frame_bounds(
    viewport: Size<Pixels>,
    decorations: Decorations,
    maximized: bool,
) -> Bounds<Pixels> {
    let (left, top, right, bottom) = csd_edge_insets(decorations, maximized);
    Bounds::from_corners(
        point(left, top),
        point(
            (viewport.width - right).max(left),
            (viewport.height - bottom).max(top),
        ),
    )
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
    Palette,
    FrontmatterField(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteAction {
    NewFile,
    OpenFile,
    OpenFolder,
    Save,
    SaveAs,
    ToggleSidebar,
    ToggleFrontmatterPane,
    ToggleFrontmatterCollapse,
    ToggleFocusMode,
    ToggleFind,
    ToggleTheme,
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
    ToggleTask,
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
        label: "Find in document",
        shortcut: "Ctrl+F",
        action: PaletteAction::ToggleFind,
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
        label: "Toggle Dark / Light theme",
        shortcut: "Ctrl+Shift+T",
        action: PaletteAction::ToggleTheme,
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
        label: "Toggle task checkbox",
        shortcut: "Ctrl+Enter",
        action: PaletteAction::ToggleTask,
    },
];

pub struct EditApp {
    focus_handle: FocusHandle,
    field: Entity<BrailleField>,
    config: EditorConfig,
    theme_pref: ThemePreference,
    theme_mode: ThemeMode,
    zoom_percent: u16,

    editor: MarkdownEditor,
    current_path: Option<PathBuf>,
    saved_snapshot: String,
    workspace_dir: Option<PathBuf>,
    workspace_files: Vec<PathBuf>,
    hugo_site: Option<HugoSite>,
    frontmatter_pane_open: bool,
    frontmatter_collapsed: bool,
    frontmatter_scroll: ScrollHandle,
    /// Mirrors text/list fields in `editor.doc.frontmatter` by index.
    fm_buffers: Vec<(String, TextBuffer)>,
    sidebar_open: bool,
    focus_mode: bool,
    sidebar_scroll: ScrollHandle,

    active_input: ActiveInput,
    dragging_editor: bool,

    find_open: bool,
    find_input: TextBuffer,
    find_case_sensitive: bool,
    find_matches: Vec<Range<usize>>,
    find_index: usize,

    palette_open: bool,
    palette_input: TextBuffer,
    palette_selected: usize,

    status_notice: Option<(String, Instant)>,
}

impl EditApp {
    pub fn new(initial_path: Option<PathBuf>, demo_mode: bool, cx: &mut Context<Self>) -> Self {
        let config = EditorConfig::load();
        let theme_pref = ThemePreference::from_config_str(&config.theme);
        let theme_mode = theme_pref.resolve(WindowAppearance::Dark);
        let zoom_percent = clamp_zoom_percent(config.zoom_percent);

        let field = cx
            .new(|cx| BrailleField::new(theme_mode, BraillePattern::Drift, BrailleMask::Edges, cx));

        let initial_text = if demo_mode { WELCOME_MARKDOWN } else { "" };

        let mut app = Self {
            focus_handle: cx.focus_handle(),
            field,
            sidebar_open: config.sidebar_open,
            focus_mode: config.focus_mode,
            config,
            theme_pref,
            theme_mode,
            zoom_percent,
            editor: MarkdownEditor::new(initial_text),
            current_path: None,
            saved_snapshot: initial_text.to_string(),
            workspace_dir: None,
            workspace_files: Vec::new(),
            hugo_site: None,
            frontmatter_pane_open: false,
            frontmatter_collapsed: false,
            frontmatter_scroll: ScrollHandle::new(),
            fm_buffers: Vec::new(),
            sidebar_scroll: ScrollHandle::new(),
            active_input: ActiveInput::Editor,
            dragging_editor: false,
            find_open: false,
            find_input: TextBuffer::new(),
            find_case_sensitive: false,
            find_matches: Vec::new(),
            find_index: 0,
            palette_open: false,
            palette_input: TextBuffer::new(),
            palette_selected: 0,
            status_notice: None,
        };

        if let Some(path) = initial_path {
            if path.is_dir() {
                app.open_folder_path(path);
            } else if path.is_file() {
                app.load_file_path(path);
            } else {
                // New file path specified on CLI
                app.current_path = Some(path);
                app.editor.set_text("");
                app.saved_snapshot = String::new();
            }
        }

        app
    }

    pub fn saved_window_bounds(&self, cx: &gpui::App) -> WindowBounds {
        initial_window_bounds(&self.config, cx)
    }

    pub fn attach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_mode = self.theme_pref.resolve(window.appearance());
        self.sync_field_theme(cx);
        window.focus(&self.focus_handle);
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref == ThemePreference::System {
                this.theme_mode = this.theme_pref.resolve(window.appearance());
                this.sync_field_theme(cx);
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_bounds(window, |this, window, _cx| {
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
                this.persist_config();
            }
        })
        .detach();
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

    fn is_dirty(&self) -> bool {
        self.editor.buffer.as_str() != self.saved_snapshot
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
        self.config.save();
    }

    fn after_editor_edit(&mut self, cx: &mut Context<Self>) {
        self.editor.reanalyze();
        self.sync_fm_buffers_from_doc(None);
        if self.find_open {
            self.recompute_find_matches();
        }
        cx.notify();
    }

    /// Re-syncs the right-sidebar `TextBuffer`s from `editor.doc.frontmatter`.
    /// When `skip_idx` is `Some(i)`, that field's buffer is preserved (because
    /// the user is actively typing in it).
    fn sync_fm_buffers_from_doc(&mut self, skip_idx: Option<usize>) {
        let Some(ref fm) = self.editor.doc.frontmatter else {
            self.fm_buffers.clear();
            if matches!(self.active_input, ActiveInput::FrontmatterField(_)) {
                self.active_input = ActiveInput::Editor;
            }
            return;
        };

        let mut next: Vec<(String, TextBuffer)> = Vec::with_capacity(fm.fields.len());
        for (i, field) in fm.fields.iter().enumerate() {
            let desired = match &field.value {
                FrontmatterValue::Text(s) => s.clone(),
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

    /// Writes a modified field from the right-sidebar pane back into the
    /// document's frontmatter as an undoable edit.
    fn commit_fm_field(&mut self, field_idx: usize, cx: &mut Context<Self>) {
        let Some(mut fm) = self.editor.doc.frontmatter.clone() else {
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
            FrontmatterValue::Text(s) => *s = raw.to_string(),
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
        let serialized = serialize_frontmatter(&fm);
        let old_range = fm.byte_range.clone();
        let delta = serialized.len() as isize - old_range.len() as isize;
        let old_cursor = self.editor.buffer.cursor();
        let new_cursor = if old_cursor > old_range.end {
            (old_cursor as isize + delta).max(0) as usize
        } else {
            old_cursor.min(serialized.len())
        };
        self.editor
            .buffer
            .replace_range_undoable(old_range, &serialized, new_cursor, new_cursor);
        self.editor.reanalyze();
        if self.find_open {
            self.recompute_find_matches();
        }
        cx.notify();
    }

    fn toggle_fm_bool(&mut self, field_idx: usize, cx: &mut Context<Self>) {
        let Some(mut fm) = self.editor.doc.frontmatter.clone() else {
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
        let serialized = serialize_frontmatter(&fm);
        let old_range = fm.byte_range.clone();
        let delta = serialized.len() as isize - old_range.len() as isize;
        let old_cursor = self.editor.buffer.cursor();
        let new_cursor = if old_cursor > old_range.end {
            (old_cursor as isize + delta).max(0) as usize
        } else {
            old_cursor.min(serialized.len())
        };
        self.editor
            .buffer
            .replace_range_undoable(old_range, &serialized, new_cursor, new_cursor);
        self.after_editor_edit(cx);
    }

    fn add_fm_field(&mut self, key: &str, value: FrontmatterValue, cx: &mut Context<Self>) {
        let Some(mut fm) = self.editor.doc.frontmatter.clone() else {
            return;
        };
        fm.set_field(key, value);
        let serialized = serialize_frontmatter(&fm);
        let old_range = fm.byte_range.clone();
        let delta = serialized.len() as isize - old_range.len() as isize;
        let old_cursor = self.editor.buffer.cursor();
        let new_cursor = if old_cursor > old_range.end {
            (old_cursor as isize + delta).max(0) as usize
        } else {
            old_cursor.min(serialized.len())
        };
        self.editor
            .buffer
            .replace_range_undoable(old_range, &serialized, new_cursor, new_cursor);
        self.after_editor_edit(cx);
    }

    fn insert_default_frontmatter(&mut self, cx: &mut Context<Self>) {
        if self.editor.doc.frontmatter.is_some() {
            return;
        }
        let title = self
            .current_path
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled")
            .replace('-', " ");
        let template = default_hugo_frontmatter(&title);
        let new_cursor = self.editor.buffer.cursor() + template.len();
        self.editor
            .buffer
            .replace_range_undoable(0..0, &template, new_cursor, new_cursor);
        self.frontmatter_pane_open = true;
        self.frontmatter_collapsed = true;
        self.after_editor_edit(cx);
        self.set_notice("Added Hugo frontmatter", cx);
    }

    fn update_hugo_detection(&mut self, path: &Path) {
        self.hugo_site = detect_hugo_site(path);
        if self.hugo_site.is_some() {
            self.frontmatter_pane_open = true;
            if self.editor.doc.frontmatter.is_some() {
                self.frontmatter_collapsed = true;
            }
        }
    }

    fn recompute_find_matches(&mut self) {
        self.find_matches = find_matches(
            self.editor.buffer.as_str(),
            self.find_input.as_str(),
            self.find_case_sensitive,
        );
        if self.find_matches.is_empty() {
            self.find_index = 0;
        } else if self.find_index >= self.find_matches.len() {
            self.find_index = 0;
        }
    }

    fn jump_to_current_match(&mut self) {
        if let Some(m) = self.find_matches.get(self.find_index).cloned() {
            self.editor.buffer.move_to(m.start, false);
            self.editor.buffer.move_to(m.end, true);
        }
    }

    fn step_find(&mut self, dir: isize, cx: &mut Context<Self>) {
        if self.find_matches.is_empty() {
            return;
        }
        let len = self.find_matches.len() as isize;
        self.find_index = ((self.find_index as isize + dir).rem_euclid(len)) as usize;
        self.jump_to_current_match();
        cx.notify();
    }

    fn load_file_path(&mut self, path: PathBuf) {
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                let normalized = raw.replace("\r\n", "\n");
                self.editor.set_text(normalized.clone());
                self.saved_snapshot = normalized;
                if let Some(parent) = path.parent()
                    && self.workspace_dir.is_none()
                {
                    self.scan_folder(parent.to_path_buf());
                }
                self.config.push_recent(path.clone());
                self.update_hugo_detection(&path);
                self.sync_fm_buffers_from_doc(None);
                self.current_path = Some(path);
                self.persist_config();
                if self.find_open {
                    self.recompute_find_matches();
                }
            }
            Err(err) => {
                self.status_notice = Some((
                    format!("Could not open file: {err}"),
                    Instant::now() + Duration::from_secs(4),
                ));
            }
        }
    }

    fn open_folder_path(&mut self, dir: PathBuf) {
        self.update_hugo_detection(&dir);
        self.scan_folder(dir);
        self.sidebar_open = true;
        if let Some(first) = self.workspace_files.first().cloned() {
            self.load_file_path(first);
        }
    }

    fn scan_folder(&mut self, dir: PathBuf) {
        let mut files = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && is_markdown_like(&path) {
                    files.push(path);
                }
            }
        }
        files.sort();
        self.workspace_dir = Some(dir);
        self.workspace_files = files;
    }

    fn new_document(&mut self, cx: &mut Context<Self>) {
        self.current_path = None;
        self.editor.set_text("");
        self.saved_snapshot = String::new();
        self.active_input = ActiveInput::Editor;
        self.set_notice("New document", cx);
    }

    fn save_current(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.current_path.clone() {
            self.write_to_path(path, cx);
        } else {
            self.save_as_dialog(cx);
        }
    }

    fn write_to_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let content = self.editor.buffer.as_str().to_string();
        match std::fs::write(&path, &content) {
            Ok(()) => {
                self.saved_snapshot = content;
                self.config.push_recent(path.clone());
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                if let Some(parent) = path.parent()
                    && self.workspace_dir.as_deref() == Some(parent)
                {
                    self.scan_folder(parent.to_path_buf());
                }
                self.current_path = Some(path);
                self.persist_config();
                self.set_notice(format!("Saved {name}"), cx);
            }
            Err(err) => {
                self.set_notice(format!("Save failed: {err}"), cx);
            }
        }
    }

    fn open_file_dialog(&mut self, cx: &mut Context<Self>) {
        let start_dir = self
            .current_path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace_dir.clone());
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new()
                        .add_filter("Markdown", &["md", "markdown", "mdown", "mkd", "txt"]);
                    if let Some(dir) = start_dir {
                        dlg = dlg.set_directory(dir);
                    }
                    dlg.pick_file()
                })
                .await;
            if let Some(path) = picked {
                let _ = this.update(cx, |this, cx| {
                    this.load_file_path(path);
                    this.active_input = ActiveInput::Editor;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn open_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let start_dir = self.workspace_dir.clone();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new();
                    if let Some(dir) = start_dir {
                        dlg = dlg.set_directory(dir);
                    }
                    dlg.pick_folder()
                })
                .await;
            if let Some(dir) = picked {
                let _ = this.update(cx, |this, cx| {
                    this.open_folder_path(dir);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn save_as_dialog(&mut self, cx: &mut Context<Self>) {
        let start_dir = self
            .current_path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace_dir.clone());
        let suggested = self
            .current_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("untitled.md")
            .to_string();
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
                    this.write_to_path(path, cx);
                });
            }
        })
        .detach();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.theme_mode = self.theme_mode.toggle();
        self.theme_pref = match self.theme_mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
        self.sync_field_theme(cx);
        self.persist_config();
        self.set_notice(format!("Theme: {}", self.theme_mode.label()), cx);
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

    fn toggle_task_at_line(&mut self, line_idx: usize, cx: &mut Context<Self>) {
        if let Some(line) = self.editor.doc.lines.get(line_idx)
            && let Some(edit) = toggle_checkbox(self.editor.buffer.as_str(), line.byte_range.start)
        {
            self.editor.buffer.replace_range_undoable(
                edit.range,
                &edit.replacement,
                self.editor.buffer.cursor(),
                self.editor.buffer.anchor(),
            );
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
            PaletteAction::SaveAs => self.save_as_dialog(cx),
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
                if self.editor.doc.frontmatter.is_some() {
                    self.frontmatter_collapsed = !self.frontmatter_collapsed;
                    if self.frontmatter_collapsed {
                        // Move caret below frontmatter if it was sitting inside it.
                        if let Some(ref fm) = self.editor.doc.frontmatter
                            && self.editor.buffer.cursor() <= fm.byte_range.end
                        {
                            let after =
                                (fm.byte_range.end + 1).min(self.editor.buffer.as_str().len());
                            self.editor.buffer.place_cursor(after, false);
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
            PaletteAction::ToggleFind => {
                self.find_open = true;
                self.active_input = ActiveInput::Find;
                if let Some(sel) = self.editor.buffer.selected_text()
                    && !sel.contains('\n')
                    && sel.len() <= 80
                {
                    self.find_input.set_text(sel);
                }
                self.find_input.select_all();
                self.recompute_find_matches();
                cx.notify();
            }
            PaletteAction::ToggleTheme => self.toggle_theme(cx),
            PaletteAction::ZoomIn => self.adjust_zoom(ZOOM_STEP_PERCENT as i16, cx),
            PaletteAction::ZoomOut => self.adjust_zoom(-(ZOOM_STEP_PERCENT as i16), cx),
            PaletteAction::ZoomReset => self.reset_zoom(cx),
            PaletteAction::FormatBold => {
                self.editor.buffer.wrap_selection("**", "**", "bold");
                self.after_editor_edit(cx);
            }
            PaletteAction::FormatItalic => {
                self.editor.buffer.wrap_selection("*", "*", "italic");
                self.after_editor_edit(cx);
            }
            PaletteAction::FormatCode => {
                self.editor.buffer.wrap_selection("`", "`", "code");
                self.after_editor_edit(cx);
            }
            PaletteAction::FormatStrike => {
                self.editor
                    .buffer
                    .wrap_selection("~~", "~~", "strikethrough");
                self.after_editor_edit(cx);
            }
            PaletteAction::FormatLink => {
                self.editor
                    .buffer
                    .wrap_selection("[", "](https://)", "link");
                self.after_editor_edit(cx);
            }
            PaletteAction::Heading1 => self.apply_heading(1, cx),
            PaletteAction::Heading2 => self.apply_heading(2, cx),
            PaletteAction::Heading3 => self.apply_heading(3, cx),
            PaletteAction::ToggleTask => {
                let cursor = self.editor.buffer.cursor();
                if let Some(edit) = toggle_checkbox(self.editor.buffer.as_str(), cursor) {
                    self.editor.buffer.replace_range_undoable(
                        edit.range,
                        &edit.replacement,
                        edit.cursor,
                        edit.anchor,
                    );
                    self.after_editor_edit(cx);
                }
            }
        }
    }

    fn apply_heading(&mut self, level: u8, cx: &mut Context<Self>) {
        let edit = toggle_heading(
            self.editor.buffer.as_str(),
            self.editor.buffer.cursor(),
            level,
        );
        self.editor.buffer.replace_range_undoable(
            edit.range,
            &edit.replacement,
            edit.cursor,
            edit.anchor,
        );
        self.after_editor_edit(cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        let key_owned = canonical_key(&ks.key);
        let key = key_owned.as_str();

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

        // Global Ctrl shortcuts (when palette is closed)
        if ctrl {
            match key {
                "s" => {
                    if shift {
                        self.save_as_dialog(cx);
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
                "f" => {
                    if shift {
                        self.run_palette_action(PaletteAction::ToggleFocusMode, cx);
                    } else {
                        self.run_palette_action(PaletteAction::ToggleFind, cx);
                    }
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
                "b" if self.active_input == ActiveInput::Editor => {
                    self.run_palette_action(PaletteAction::FormatBold, cx);
                    return;
                }
                "i" if self.active_input == ActiveInput::Editor => {
                    self.run_palette_action(PaletteAction::FormatItalic, cx);
                    return;
                }
                "e" if self.active_input == ActiveInput::Editor => {
                    self.run_palette_action(PaletteAction::FormatCode, cx);
                    return;
                }
                "x" if shift && self.active_input == ActiveInput::Editor => {
                    self.run_palette_action(PaletteAction::FormatStrike, cx);
                    return;
                }
                "l" if self.active_input == ActiveInput::Editor => {
                    self.run_palette_action(PaletteAction::FormatLink, cx);
                    return;
                }
                "1" if self.active_input == ActiveInput::Editor => {
                    self.apply_heading(1, cx);
                    return;
                }
                "2" if self.active_input == ActiveInput::Editor => {
                    self.apply_heading(2, cx);
                    return;
                }
                "3" if self.active_input == ActiveInput::Editor => {
                    self.apply_heading(3, cx);
                    return;
                }
                "4" if self.active_input == ActiveInput::Editor => {
                    self.apply_heading(4, cx);
                    return;
                }
                "enter" if self.active_input == ActiveInput::Editor => {
                    self.run_palette_action(PaletteAction::ToggleTask, cx);
                    return;
                }
                _ => {}
            }
        }

        // Find input
        if self.find_open && self.active_input == ActiveInput::Find {
            if key == "enter" {
                cx.stop_propagation();
                self.step_find(if shift { -1 } else { 1 }, cx);
                return;
            }
            if self.find_input.handle_keystroke(ks, false, false, cx) != InputKeyOutcome::Ignored {
                cx.stop_propagation();
                self.recompute_find_matches();
                self.jump_to_current_match();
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

        // Main Editor input
        if self.active_input == ActiveInput::Editor {
            // Up/Down visual motion across per-line StyledText layouts
            if !ctrl && (key == "up" || key == "down") {
                cx.stop_propagation();
                self.editor
                    .move_vertical_visual(if key == "up" { -1 } else { 1 }, shift);
                cx.notify();
                return;
            }

            // Tab / Shift+Tab line indentation
            if key == "tab" && !ctrl {
                cx.stop_propagation();
                let edit = indent_selection(
                    self.editor.buffer.as_str(),
                    self.editor.buffer.cursor(),
                    self.editor.buffer.anchor(),
                    shift,
                );
                self.editor.buffer.replace_range_undoable(
                    edit.range,
                    &edit.replacement,
                    edit.cursor,
                    edit.anchor,
                );
                self.after_editor_edit(cx);
                return;
            }

            // Smart Enter (list/task/blockquote continuation)
            if key == "enter" && !ctrl && !shift && self.editor.buffer.selection().is_none() {
                if let Some(edit) =
                    smart_enter(self.editor.buffer.as_str(), self.editor.buffer.cursor())
                {
                    cx.stop_propagation();
                    self.editor.buffer.replace_range_undoable(
                        edit.range,
                        &edit.replacement,
                        edit.cursor,
                        edit.anchor,
                    );
                    self.after_editor_edit(cx);
                    return;
                }
            }

            if self.editor.buffer.handle_keystroke(ks, true, false, cx) != InputKeyOutcome::Ignored
            {
                cx.stop_propagation();
                self.after_editor_edit(cx);
            }
        }
    }

    fn on_editor_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.active_input = ActiveInput::Editor;
        let idx = self.editor.byte_index_for_point(event.position);
        match event.click_count {
            2 => self.editor.buffer.select_word_at(idx),
            3 => self.editor.buffer.select_line_at(idx),
            _ => self.editor.buffer.place_cursor(idx, event.modifiers.shift),
        }
        self.dragging_editor = true;
        cx.notify();
    }

    fn on_editor_middle_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.active_input = ActiveInput::Editor;
        let primary = TextBuffer::primary_text(cx);
        let idx = self.editor.byte_index_for_point(event.position);
        self.editor.buffer.place_cursor(idx, false);
        if let Some(text) = primary {
            self.editor.buffer.paste_text(&text, true);
            self.after_editor_edit(cx);
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dragging_editor && event.pressed_button == Some(MouseButton::Left) {
            let idx = self.editor.byte_index_for_point(event.position);
            if self.editor.buffer.extend_to(idx) {
                cx.notify();
            }
        }
    }

    fn on_mouse_up(&mut self, _event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dragging_editor {
            self.dragging_editor = false;
            self.editor.buffer.publish_primary(false, cx);
        }
    }

    fn active_buffer_mut(&mut self) -> Option<&mut TextBuffer> {
        match self.active_input {
            ActiveInput::Editor => Some(&mut self.editor.buffer),
            ActiveInput::Find => Some(&mut self.find_input),
            ActiveInput::Palette => Some(&mut self.palette_input),
            ActiveInput::FrontmatterField(i) => self.fm_buffers.get_mut(i).map(|(_, b)| b),
        }
    }

    fn active_buffer(&self) -> Option<&TextBuffer> {
        match self.active_input {
            ActiveInput::Editor => Some(&self.editor.buffer),
            ActiveInput::Find => Some(&self.find_input),
            ActiveInput::Palette => Some(&self.palette_input),
            ActiveInput::FrontmatterField(i) => self.fm_buffers.get(i).map(|(_, b)| b),
        }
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

        let title = self
            .current_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled.md")
            .to_string();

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
                    if dirty { "Save" } else { "Saved" },
                    None,
                    if dirty {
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
            );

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
                    if self.hugo_site.is_some() {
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
                fl_icon_button(
                    "btn-theme",
                    if self.theme_mode == ThemeMode::Dark {
                        Icon::Sun
                    } else {
                        Icon::Moon
                    },
                    "Toggle theme",
                    Some("Ctrl+Shift+T".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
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
            right_cluster =
                right_cluster
                    .child(div().w(px(1.0)).h(px(18.0)).mx(px(4.0)).bg(theme.line))
                    .child(
                        div()
                            .id("win-min")
                            .w(px(36.0))
                            .h(theme.sp(44.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.mute)
                            .hover(|s| s.bg(theme.hover).text_color(theme.ink))
                            .cursor_pointer()
                            .on_click(|_, window, _| window.minimize_window())
                            .child(div().w(px(10.0)).h(px(1.5)).bg(theme.mute)),
                    )
                    .child(
                        div()
                            .id("win-max")
                            .w(px(36.0))
                            .h(theme.sp(44.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(theme.hover))
                            .cursor_pointer()
                            .on_click(|_, window, _| window.zoom_window())
                            .child(
                                div().w(px(9.0)).h(px(9.0)).border_1().border_color(
                                    if is_maximized { theme.sig } else { theme.mute },
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("win-close")
                            .w(px(40.0))
                            .h(theme.sp(44.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(theme.danger_fill))
                            .cursor_pointer()
                            .on_click(|_, window, _| window.remove_window())
                            .child(fl_icon(Icon::Close, 13.0, theme.mute)),
                    );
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
                d.on_mouse_down(MouseButton::Left, |event, window, _| {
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
        let active_line = self.editor.line_index_for_byte(self.editor.buffer.cursor());

        // Find the most recent outline heading at or above active_line
        let active_outline_idx = self
            .editor
            .doc
            .outline
            .iter()
            .rposition(|item| item.line_index <= active_line);

        let mut outline_list = div().flex().flex_col().gap(px(2.0));
        if self.editor.doc.outline.is_empty() {
            outline_list = outline_list.child(
                div()
                    .px(px(12.0))
                    .py(px(6.0))
                    .text_size(theme.sz(12.0))
                    .text_color(theme.mute)
                    .child("No headings yet"),
            );
        } else {
            for (idx, item) in self.editor.doc.outline.iter().enumerate() {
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
                            this.editor.jump_to_line(line_idx);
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

        // Workspace files or recent files
        let (files_heading, file_list): (String, &[PathBuf]) =
            if let Some(ref dir) = self.workspace_dir {
                let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("Folder");
                (format!("FILES · {name}"), &self.workspace_files)
            } else {
                ("RECENT FILES".to_string(), &self.config.recent_files)
            };

        let mut files_col = div().flex().flex_col().gap(px(2.0));
        if file_list.is_empty() {
            files_col = files_col.child(
                div()
                    .px(px(12.0))
                    .py(px(6.0))
                    .text_size(theme.sz(12.0))
                    .text_color(theme.mute)
                    .child("Drop a .md file or press Ctrl+O"),
            );
        } else {
            for (idx, path) in file_list.iter().enumerate() {
                let is_current = self.current_path.as_ref() == Some(path);
                let label = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file.md")
                    .to_string();
                let path_clone = path.clone();
                files_col = files_col.child(
                    div()
                        .id(("file-item", idx))
                        .w_full()
                        .px(px(12.0))
                        .py(px(5.0))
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
                            this.load_file_path(path_clone.clone());
                            this.active_input = ActiveInput::Editor;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(theme.sz(12.5))
                                .text_color(if is_current { theme.ink } else { theme.mute })
                                .truncate()
                                .child(label),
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

        let content = div()
            .id("sidebar-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .flex()
            .flex_col()
            .pb(px(16.0))
            .child(section_header("OUTLINE".to_string()))
            .child(outline_list)
            .child(div().w_full().h(px(1.0)).my(px(10.0)).bg(theme.line))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .pr(px(8.0))
                    .child(section_header(files_heading))
                    .child(
                        fl_icon_button_untipped(
                            "btn-open-folder",
                            Icon::Folder,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .tooltip(fl_tooltip(
                            "Open folder",
                            Some("Ctrl+Shift+O".into()),
                            theme,
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.open_folder_dialog(cx))),
                    ),
            )
            .child(files_col);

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

    fn render_find_bar(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let count_label = if self.find_input.is_empty() {
            String::new()
        } else if self.find_matches.is_empty() {
            "0 matches".to_string()
        } else {
            format!("{} / {}", self.find_index + 1, self.find_matches.len())
        };

        div()
            .w_full()
            .px(px(16.0))
            .py(px(8.0))
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(fl_icon(Icon::Search, 14.0, theme.mute))
            .child(
                div()
                    .flex_1()
                    .max_w(px(340.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .bg(theme.bg)
                    .border_1()
                    .border_color(if self.active_input == ActiveInput::Find {
                        theme.sig
                    } else {
                        theme.line
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus_handle);
                            this.active_input = ActiveInput::Find;
                            cx.notify();
                        }),
                    )
                    .child(self.find_input.render_content(
                        "Find in document…",
                        self.active_input == ActiveInput::Find,
                        false,
                        false,
                        13.0,
                        18.0,
                        theme,
                    )),
            )
            .child(
                div()
                    .text_size(theme.sz(12.0))
                    .font_family(FONT_MONO)
                    .text_color(theme.mute)
                    .min_w(px(64.0))
                    .child(count_label),
            )
            .child(
                div()
                    .id("find-case")
                    .px(px(6.0))
                    .py(px(3.0))
                    .border_1()
                    .border_color(if self.find_case_sensitive {
                        theme.sig
                    } else {
                        theme.line
                    })
                    .bg(if self.find_case_sensitive {
                        theme.selected
                    } else {
                        theme.surf
                    })
                    .text_size(theme.sz(11.5))
                    .font_family(FONT_MONO)
                    .text_color(if self.find_case_sensitive {
                        theme.ink
                    } else {
                        theme.mute
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.find_case_sensitive = !this.find_case_sensitive;
                        this.recompute_find_matches();
                        this.jump_to_current_match();
                        cx.notify();
                    }))
                    .child("Aa"),
            )
            .child(
                fl_icon_button_untipped(
                    "find-close",
                    Icon::Close,
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.find_open = false;
                    this.active_input = ActiveInput::Editor;
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    fn render_status_bar(&self, theme: &FilamentTheme) -> AnyElement {
        let (ln, col) = line_col_at(self.editor.buffer.as_str(), self.editor.buffer.cursor());
        let st = self.editor.stats;
        let dirty = self.is_dirty();

        let left_text = if let Some(msg) = self.active_notice() {
            msg.to_string()
        } else if let Some(ref p) = self.current_path {
            p.display().to_string()
        } else {
            "Scratchpad · unsaved".to_string()
        };

        let right_text = format!(
            "{}Ln {ln}, Col {col}   ·   {} words   ·   {} chars   ·   ~{} min   ·   {}%",
            if let Some(ref site) = self.hugo_site {
                format!("HUGO: {}   ·   ", site.name)
            } else {
                String::new()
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
                        if dirty {
                            StatusKind::Warning
                        } else {
                            StatusKind::Active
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
                    .whitespace_nowrap()
                    .child(right_text),
            )
            .into_any_element()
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
        if let Some(ref site) = self.hugo_site {
            header_badges =
                header_badges.child(fl_chip(format!("Hugo · {}", site.name), true, theme));
        }
        if let Some(ref fm) = self.editor.doc.frontmatter {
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

        if let Some(ref fm) = self.editor.doc.frontmatter {
            // Inline collapse toggle button
            body = body.child(
                div()
                    .id("fm-toggle-inline")
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .bg(theme.bg)
                    .border_1()
                    .border_color(theme.line)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.line2).bg(theme.hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run_palette_action(PaletteAction::ToggleFrontmatterCollapse, cx);
                    }))
                    .child(
                        div()
                            .text_size(theme.sz(12.0))
                            .text_color(theme.mute)
                            .child(if self.frontmatter_collapsed {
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
                            .child(if self.frontmatter_collapsed {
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
                                .border_color(if val { theme.sig } else { theme.line })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.hover))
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
                                    div()
                                        .w_full()
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .bg(theme.bg)
                                        .border_1()
                                        .border_color(if is_focused {
                                            theme.sig
                                        } else {
                                            theme.line
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                window.focus(&this.focus_handle);
                                                this.active_input =
                                                    ActiveInput::FrontmatterField(idx);
                                                cx.notify();
                                            }),
                                        )
                                        .child(buf.render_content(
                                            "empty", is_focused, false, false, 12.5, 18.0, theme,
                                        )),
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
                                        div()
                                            .w_full()
                                            .px(px(8.0))
                                            .py(px(6.0))
                                            .bg(theme.bg)
                                            .border_1()
                                            .border_color(if is_focused {
                                                theme.sig
                                            } else {
                                                theme.line
                                            })
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    window.focus(&this.focus_handle);
                                                    this.active_input =
                                                        ActiveInput::FrontmatterField(idx);
                                                    cx.notify();
                                                }),
                                            )
                                            .child(buf.render_content(
                                                "comma, separated",
                                                is_focused,
                                                false,
                                                false,
                                                12.5,
                                                18.0,
                                                theme,
                                            )),
                                    )
                                    .when(!items.is_empty(), |d| d.child(chips)),
                            );
                        }
                    }
                }
            }

            // Quick-add buttons for common Hugo fields not yet present
            let suggestions: [(&'static str, FrontmatterValue); 5] = [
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
                            .border_color(theme.line)
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(11.0))
                            .text_color(theme.mute)
                            .cursor_pointer()
                            .hover(|s| s.border_color(theme.sig).text_color(theme.ink))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.add_fm_field(k, v.clone(), cx);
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
                    .child(fl_kbd(entry.shortcut, theme)),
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
                    .child(div().flex_1().child(self.palette_input.render_content(
                        "Type a command…",
                        true,
                        false,
                        false,
                        14.0,
                        20.0,
                        theme,
                    ))),
            )
            .child(list);

        div()
            .id("palette-scrim")
            .absolute()
            .inset_0()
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
                self.recompute_find_matches();
                cx.notify();
            }
            ActiveInput::Palette => {
                self.palette_selected = 0;
                cx.notify();
            }
            ActiveInput::FrontmatterField(idx) => {
                self.commit_fm_field(idx, cx);
            }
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
                self.recompute_find_matches();
                cx.notify();
            }
            ActiveInput::Palette => {
                self.palette_selected = 0;
                cx.notify();
            }
            ActiveInput::FrontmatterField(idx) => {
                self.commit_fm_field(idx, cx);
            }
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.active_buffer()?.bounds_for_utf16(range_utf16)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.active_input == ActiveInput::Editor {
            let byte = self.editor.byte_index_for_point(point);
            let utf16 = self.editor.buffer.as_str()[..byte]
                .chars()
                .map(char::len_utf16)
                .sum();
            Some(utf16)
        } else {
            self.active_buffer()?.utf16_index_for_point(point)
        }
    }
}

impl Render for EditApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = FilamentTheme::from_mode(self.theme_mode).with_scale(self.zoom_scale());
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

        let editor_lines = self.editor.render_lines(
            &theme,
            self.active_input == ActiveInput::Editor && !self.palette_open,
            matches_slice,
            active_match,
            self.frontmatter_collapsed,
            on_toggle_task,
            on_toggle_frontmatter,
        );

        let editor_scroll_body = div()
            .id("editor-scroll")
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_editor_mouse_down))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(Self::on_editor_middle_down),
            )
            .on_mouse_move(cx.listener(Self::on_mouse_move))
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
            .child(
                fl_yscroll_overlay(&self.editor.scroll, &theme, "editor-sb", editor_scroll_body)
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
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                if let Some(first) = paths.paths().first() {
                    if first.is_dir() {
                        this.open_folder_path(first.clone());
                    } else {
                        this.load_file_path(first.clone());
                    }
                    cx.notify();
                }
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
            .when(self.palette_open, |d| {
                d.child(self.render_palette(&theme, cx))
            })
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
            );

        // Client-side window resize border inset (0 on maximized/tiled edges)
        if is_csd && has_any_inset {
            let resize_handle = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
                div().id(id).cursor(cursor).on_mouse_down(
                    MouseButton::Left,
                    move |_, window, cx| {
                        cx.stop_propagation();
                        window.start_window_resize(edge);
                    },
                )
            };

            let mut wrapper = div()
                .size_full()
                .flex()
                .flex_col()
                .pl(inset_l)
                .pt(inset_t)
                .pr(inset_r)
                .pb(inset_b)
                .relative()
                .child(app_frame);

            if inset_t > px(0.0) {
                wrapper = wrapper.child(
                    resize_handle("rz-n", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                        .absolute()
                        .top_0()
                        .left(inset_l)
                        .right(inset_r)
                        .h(inset_t),
                );
            }
            if inset_b > px(0.0) {
                wrapper = wrapper.child(
                    resize_handle("rz-s", ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                        .absolute()
                        .bottom_0()
                        .left(inset_l)
                        .right(inset_r)
                        .h(inset_b),
                );
            }
            if inset_l > px(0.0) {
                wrapper = wrapper.child(
                    resize_handle("rz-w", ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                        .absolute()
                        .left_0()
                        .top(inset_t)
                        .bottom(inset_b)
                        .w(inset_l),
                );
            }
            if inset_r > px(0.0) {
                wrapper = wrapper.child(
                    resize_handle("rz-e", ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                        .absolute()
                        .right_0()
                        .top(inset_t)
                        .bottom(inset_b)
                        .w(inset_r),
                );
            }
            if inset_t > px(0.0) && inset_l > px(0.0) {
                wrapper = wrapper.child(
                    resize_handle(
                        "rz-nw",
                        ResizeEdge::TopLeft,
                        CursorStyle::ResizeUpLeftDownRight,
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(inset_l)
                    .h(inset_t),
                );
            }
            if inset_t > px(0.0) && inset_r > px(0.0) {
                wrapper = wrapper.child(
                    resize_handle(
                        "rz-ne",
                        ResizeEdge::TopRight,
                        CursorStyle::ResizeUpRightDownLeft,
                    )
                    .absolute()
                    .top_0()
                    .right_0()
                    .w(inset_r)
                    .h(inset_t),
                );
            }
            if inset_b > px(0.0) && inset_l > px(0.0) {
                wrapper = wrapper.child(
                    resize_handle(
                        "rz-sw",
                        ResizeEdge::BottomLeft,
                        CursorStyle::ResizeUpRightDownLeft,
                    )
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w(inset_l)
                    .h(inset_b),
                );
            }
            if inset_b > px(0.0) && inset_r > px(0.0) {
                wrapper = wrapper.child(
                    resize_handle(
                        "rz-se",
                        ResizeEdge::BottomRight,
                        CursorStyle::ResizeUpLeftDownRight,
                    )
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .w(inset_r)
                    .h(inset_b),
                );
            }
            wrapper.into_any_element()
        } else {
            app_frame.into_any_element()
        }
    }
}

fn is_markdown_like(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "mdown" | "mkd" | "mdx" | "txt"
    )
}
