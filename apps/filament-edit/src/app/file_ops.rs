//! File operations from the sidebar's folder tree, and the keys and overlays
//! of Go to file and Find in files.
//!
//! Right-clicking (or long-pressing) a file or folder in the tree opens a
//! menu: Open, New file…, New folder…, Rename…, Move to Trash…, Reveal in
//! file manager and Copy path. Names are typed in a field in the tree, in
//! place of the row being renamed or under the folder getting a new entry
//! (or in a small dialog when the tree can't show it). Creating and
//! renaming never replace an existing file (`md_core::file_ops`); moving to
//! the Trash asks first and goes through the desktop's Trash portal (or
//! GLib's `gio trash` where there is none), never deleting anything. All of
//! it runs off the UI thread, and the tree catches up through the watcher.
//! The palette has the same commands for the active document's file, and
//! F2 renames it.

use super::{ActiveInput, EditApp, display_name};
use crate::document::{DiskRead, DocId};
use filament_ui::{
    ButtonVariant, FieldState, FilamentTheme, FlField, InputKeyOutcome, MenuItem, TextBuffer,
    canonical_key, fl_button, fl_error_mark, fl_kbd, fl_menu, fl_panel, menu_step,
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, CursorStyle, FontWeight, Keystroke, MouseButton,
    MouseDownEvent, Pixels, Point, Window, anchored, deferred, div, prelude::*, px,
};
use md_core::detect_hugo_site;
use md_core::file_ops::{
    check_name, create_file, create_folder, document_name, moved_path, rename_no_clobber,
};
use std::path::{Path, PathBuf};

/// The one-line fields of Go to file, Find in files, the name field, and the
/// Hugo panel's new-content title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PanelInput {
    QuickOpen,
    Search,
    Name,
    HugoTitle,
}

/// The palette's file commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FilesAction {
    GoToFile,
    FindInFiles,
    NewFile,
    NewFolder,
    Rename,
    Trash,
    Reveal,
    CopyPath,
}

/// A row of the folder tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TreeTarget {
    File(PathBuf),
    Dir(PathBuf),
    /// A folder at the top of the tree.
    Root(PathBuf),
}

impl TreeTarget {
    fn path(&self) -> &Path {
        match self {
            TreeTarget::File(p) | TreeTarget::Dir(p) | TreeTarget::Root(p) => p,
        }
    }

    /// The folder a new file or folder made from this row goes in.
    fn folder(&self) -> PathBuf {
        match self {
            TreeTarget::File(p) => p.parent().map(Path::to_path_buf).unwrap_or_default(),
            TreeTarget::Dir(p) | TreeTarget::Root(p) => p.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeAction {
    Open,
    NewFile,
    NewFolder,
    Rename,
    Trash,
    Reveal,
    CopyPath,
    RemoveRoot,
}

struct TreeMenu {
    target: TreeTarget,
    position: Point<Pixels>,
    items: Vec<MenuItem>,
    actions: Vec<Option<TreeAction>>,
    highlighted: Option<usize>,
}

/// The rows of the tree's menu for `target`. `removable`: a folder opened
/// into the workspace, which can be taken out of the sidebar; `active`:
/// the file is the document in the editor, which F2 renames.
fn tree_menu_rows(
    target: &TreeTarget,
    removable: bool,
    active: bool,
) -> (Vec<MenuItem>, Vec<Option<TreeAction>>) {
    let mut items = Vec::new();
    let mut actions = Vec::new();
    let mut push = |item: MenuItem, action: Option<TreeAction>| {
        items.push(item);
        actions.push(action);
    };
    if matches!(target, TreeTarget::File(_)) {
        push(MenuItem::new("Open"), Some(TreeAction::Open));
        push(MenuItem::separator(), None);
    }
    push(MenuItem::new("New file…"), Some(TreeAction::NewFile));
    push(MenuItem::new("New folder…"), Some(TreeAction::NewFolder));
    push(MenuItem::separator(), None);
    if !matches!(target, TreeTarget::Root(_)) {
        let rename = MenuItem::new("Rename…");
        push(
            if active { rename.kbd("F2") } else { rename },
            Some(TreeAction::Rename),
        );
        push(
            MenuItem::new("Move to Trash…").danger(),
            Some(TreeAction::Trash),
        );
        push(MenuItem::separator(), None);
    }
    push(
        MenuItem::new("Reveal in file manager"),
        Some(TreeAction::Reveal),
    );
    push(MenuItem::new("Copy path"), Some(TreeAction::CopyPath));
    if removable {
        push(MenuItem::separator(), None);
        push(
            MenuItem::new("Remove folder from sidebar"),
            Some(TreeAction::RemoveRoot),
        );
    }
    (items, actions)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NameKind {
    NewFile { dir: PathBuf },
    NewFolder { dir: PathBuf },
    Rename { path: PathBuf, is_dir: bool },
}

/// The field a name is typed into.
pub(super) struct NameEdit {
    kind: NameKind,
    pub(super) input: TextBuffer,
    /// What is wrong with the name, or why the operation failed.
    error: Option<String>,
    /// The tree row the field replaces (a rename) or sits under (new).
    anchor: PathBuf,
    /// Shown in the tree; otherwise in a small dialog.
    in_tree: bool,
    /// The operation is running.
    working: bool,
    /// Shown before the field: the folder just made for the new file.
    prefix: Option<String>,
}

struct TrashPrompt {
    path: PathBuf,
    is_dir: bool,
    /// 0: Move to Trash, 1: Cancel.
    choice: usize,
    /// Open documents in it.
    open: Vec<String>,
}

#[derive(Default)]
pub(super) struct FileOps {
    menu: Option<TreeMenu>,
    pub(super) edit: Option<NameEdit>,
    trash: Option<TrashPrompt>,
}

/// A file operation for the background.
#[derive(Debug, Clone)]
enum Job {
    NewFile {
        dir: PathBuf,
        name: String,
    },
    NewFolder {
        dir: PathBuf,
        name: String,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
        is_dir: bool,
    },
}

impl Job {
    fn run(&self) -> std::io::Result<PathBuf> {
        match self {
            Job::NewFile { dir, name } => create_file(dir, name),
            Job::NewFolder { dir, name } => create_folder(dir, name),
            Job::Rename { from, to, .. } => rename_no_clobber(from, to).map(|()| to.clone()),
        }
    }

    fn name(&self) -> String {
        match self {
            Job::NewFile { name, .. } | Job::NewFolder { name, .. } => name.clone(),
            Job::Rename { to, .. } => display_name(to),
        }
    }
}

/// A file system error in plain words. `name` is what was being made or
/// renamed to.
fn io_message(err: &std::io::Error, name: &str) -> String {
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::AlreadyExists => format!("“{name}” already exists"),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            "You don't have permission to change this folder".to_string()
        }
        ErrorKind::NotFound => "It is no longer there".to_string(),
        ErrorKind::InvalidFilename => "That name is too long".to_string(),
        _ => err.to_string(),
    }
}

/// The part of a file name before its extension, for selecting it when
/// renaming starts.
fn stem_len(name: &str) -> usize {
    name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len())
}

/// Moves `path` to the Trash: through the desktop's Trash portal, or with
/// GLib's `gio trash` where there is no portal. Never deletes. Blocks.
#[cfg(target_os = "linux")]
fn move_to_trash(path: &Path) -> Result<(), String> {
    let portal = trash_with_portal(path);
    let still_there = || std::fs::symlink_metadata(path).is_ok();
    if portal.is_err() || still_there() {
        match std::process::Command::new("gio")
            .arg("trash")
            .arg("--")
            .arg(path)
            .output()
        {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let reason = stderr
                    .lines()
                    .next()
                    .and_then(|l| l.rsplit_once(": ").map(|(_, r)| r.trim().to_string()))
                    .filter(|r| !r.is_empty());
                return Err(reason
                    .or(portal.err())
                    .unwrap_or_else(|| "the Trash refused it".to_string()));
            }
            Err(_) => {
                return Err(portal
                    .err()
                    .unwrap_or_else(|| "the Trash did not take it".to_string()));
            }
        }
    }
    if still_there() {
        return Err("the Trash did not take it".to_string());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn trash_with_portal(path: &Path) -> Result<(), String> {
    use std::os::fd::AsFd;
    let file = md_core::file_ops::open_entry(path).map_err(|e| e.to_string())?;
    let result = futures::executor::block_on(async {
        ashpd::desktop::trash::TrashProxy::new()
            .await?
            .trash_file(&file.as_fd())
            .await
    });
    result.map_err(|err| match err {
        ashpd::Error::PortalNotFound(_) => "the desktop has no Trash service".to_string(),
        ashpd::Error::Zbus(ashpd::zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod"
                || name.as_str() == "org.freedesktop.DBus.Error.UnknownInterface" =>
        {
            "the desktop has no Trash service".to_string()
        }
        ashpd::Error::Portal(_) => "the desktop's Trash refused it".to_string(),
        err => err.to_string(),
    })
}

/// Moves `path` to the Recycle Bin. Where the Recycle Bin can't take it (a
/// network share, a drive without one), Windows asks before deleting it for
/// good, and Edit never deletes it unasked. Blocks.
#[cfg(windows)]
fn move_to_trash(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    use windows::core::PCWSTR;

    // A list of paths, each ending in a NUL, and the list in another. The
    // shell takes no `\\?\` paths, expands wildcards, and reads a relative
    // path against the working folder: give it only this one absolute path.
    let backslash = u16::from(b'\\');
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .map(|c| if c == u16::from(b'/') { backslash } else { c })
        .collect();
    let verbatim_unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
    let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
    let mut from = if let Some(rest) = wide.strip_prefix(verbatim_unc.as_slice()) {
        [backslash, backslash]
            .into_iter()
            .chain(rest.iter().copied())
            .collect()
    } else if let Some(rest) = wide.strip_prefix(verbatim.as_slice()) {
        rest.to_vec()
    } else {
        wide
    };
    let unsafe_char = |c: &u16| [0, u16::from(b'*'), u16::from(b'?')].contains(c);
    if !path.is_absolute() || from.iter().any(unsafe_char) {
        return Err("That name can't be moved to the Recycle Bin".to_string());
    }
    from.extend([0, 0]);
    let flags =
        FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING;
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: flags.0 as u16,
        ..Default::default()
    };
    // SAFETY: `op` is fully initialized and `from` outlives the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted.as_bool() {
        return Err("Cancelled".to_string());
    }
    if code != 0 {
        return Err(format!("the Recycle Bin refused it (error {code:#x})"));
    }
    if std::fs::symlink_metadata(path).is_ok() {
        return Err("the Recycle Bin did not take it".to_string());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn move_to_trash(_path: &Path) -> Result<(), String> {
    Err("there is no Trash here".to_string())
}

impl EditApp {
    pub(super) fn panel_buffer(&self, input: PanelInput) -> Option<&TextBuffer> {
        match input {
            PanelInput::QuickOpen => self.quick_open.as_ref().map(|q| &q.input),
            PanelInput::Search => Some(&self.file_search.input),
            PanelInput::Name => self.file_ops.edit.as_ref().map(|e| &e.input),
            PanelInput::HugoTitle => Some(&self.hugo.new_title),
        }
    }

    pub(super) fn panel_buffer_mut(&mut self, input: PanelInput) -> Option<&mut TextBuffer> {
        match input {
            PanelInput::QuickOpen => self.quick_open.as_mut().map(|q| &mut q.input),
            PanelInput::Search => Some(&mut self.file_search.input),
            PanelInput::Name => self.file_ops.edit.as_mut().map(|e| &mut e.input),
            PanelInput::HugoTitle => Some(&mut self.hugo.new_title),
        }
    }

    /// After a paste or an input method changed a field's text.
    pub(super) fn panel_input_edited(&mut self, input: PanelInput, cx: &mut Context<Self>) {
        match input {
            PanelInput::QuickOpen => self.quick_open_query_changed(),
            PanelInput::Search => self.file_search_query_changed(cx),
            PanelInput::Name => {
                if let Some(edit) = self.file_ops.edit.as_mut() {
                    edit.error = None;
                }
            }
            PanelInput::HugoTitle => {
                self.hugo.new_error = None;
            }
        }
        cx.notify();
    }

    pub(super) fn run_files_action(&mut self, action: FilesAction, cx: &mut Context<Self>) {
        if action == FilesAction::GoToFile {
            return self.open_quick_open(cx);
        }
        if action == FilesAction::FindInFiles {
            return self.open_file_search(cx);
        }
        if matches!(action, FilesAction::NewFile | FilesAction::NewFolder) {
            let dir = self
                .doc
                .path
                .as_ref()
                .and_then(|p| p.parent())
                .map(Path::to_path_buf)
                .or_else(|| self.roots.first().map(|r| r.path.clone()));
            let Some(dir) = dir else {
                return self.set_notice("Open a folder, or save this document first", cx);
            };
            let kind = if action == FilesAction::NewFile {
                NameKind::NewFile { dir }
            } else {
                NameKind::NewFolder { dir }
            };
            return self.start_name_edit(kind, cx);
        }
        let Some(path) = self.doc.path.clone() else {
            return self.set_notice("This document has no file yet: save it first", cx);
        };
        match action {
            FilesAction::Rename => self.start_name_edit(
                NameKind::Rename {
                    path,
                    is_dir: false,
                },
                cx,
            ),
            FilesAction::Trash => self.ask_trash(path, false, cx),
            FilesAction::Reveal => self.reveal_in_file_manager(&path, cx),
            FilesAction::CopyPath => self.copy_path(&path, cx),
            _ => {}
        }
    }

    /// The keys of the overlays and fields of this module, and their
    /// shortcuts. Returns whether the key was handled.
    pub(super) fn handle_files_key(
        &mut self,
        ks: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = &ks.modifiers;
        let ctrl = m.control || m.platform;
        let (alt, shift) = (m.alt, m.shift);
        let key_owned = canonical_key(&ks.key);
        let key = key_owned.as_str();

        // The Trash question takes every key.
        if let Some(prompt) = self.file_ops.trash.as_mut() {
            cx.stop_propagation();
            match key {
                "escape" => self.file_ops.trash = None,
                "enter" | "space" => {
                    if prompt.choice == 0 {
                        self.confirm_trash(cx);
                    } else {
                        self.file_ops.trash = None;
                    }
                }
                "left" | "right" | "tab" => prompt.choice = 1 - prompt.choice,
                _ => {}
            }
            cx.notify();
            return true;
        }

        // The tree's menu takes the keys that move in it; any other closes
        // it and does what it always does.
        if let Some(menu) = self.file_ops.menu.as_mut() {
            let step = match key {
                "up" => Some(-1),
                "down" => Some(1),
                "tab" => Some(if shift { -1 } else { 1 }),
                _ => None,
            };
            cx.notify();
            if let Some(delta) = step {
                cx.stop_propagation();
                menu.highlighted = menu_step(&menu.items, menu.highlighted, delta);
                return true;
            }
            match (key, menu.highlighted) {
                ("enter" | "space", Some(idx)) => {
                    cx.stop_propagation();
                    self.choose_tree_menu_item(idx, cx);
                    return true;
                }
                ("escape" | "enter" | "space", _) => {
                    cx.stop_propagation();
                    self.file_ops.menu = None;
                    return true;
                }
                _ => self.file_ops.menu = None,
            }
        }

        if ctrl && alt && !shift && key == "o" {
            cx.stop_propagation();
            if self.quick_open.is_some() {
                self.close_quick_open(cx);
            } else {
                self.open_quick_open(cx);
            }
            return true;
        }
        if ctrl && alt && !shift && key == "f" {
            cx.stop_propagation();
            if self.file_search.open && self.active_input == ActiveInput::Panel(PanelInput::Search)
            {
                self.close_file_search(cx);
            } else {
                self.open_file_search(cx);
            }
            return true;
        }
        if key == "f2" && !ctrl && !alt && !shift && self.quick_open.is_none() && !self.palette_open
        {
            cx.stop_propagation();
            self.run_files_action(FilesAction::Rename, cx);
            return true;
        }

        if self.quick_open.is_some() {
            return self.quick_open_key(ks, cx);
        }
        match self.active_input {
            ActiveInput::Panel(PanelInput::Search) => self.file_search_key(ks, window, cx),
            ActiveInput::Panel(PanelInput::Name) => self.name_edit_key(ks, cx),
            ActiveInput::Panel(PanelInput::HugoTitle) => self.hugo_title_key(ks, cx),
            _ => false,
        }
    }

    /// Whether one of this module's overlays is up, which takes the keys.
    pub(super) fn file_overlay_open(&self) -> bool {
        self.quick_open.is_some()
            || self.file_ops.menu.is_some()
            || self.file_ops.trash.is_some()
            || self.file_ops.edit.as_ref().is_some_and(|e| !e.in_tree)
    }

    /// Whether a dialog of this module is up: what is under it stays out of
    /// Tab order.
    pub(super) fn file_modal_open(&self) -> bool {
        self.file_ops.trash.is_some()
    }

    /// Before rendering: a name field left for elsewhere (a click in the
    /// editor, another field) is dropped, as if Escape had been pressed.
    pub(super) fn settle_file_ui(&mut self) {
        if let Some(edit) = &self.file_ops.edit
            && !edit.working
            && self.active_input != ActiveInput::Panel(PanelInput::Name)
        {
            self.file_ops.edit = None;
        }
    }

    pub(super) fn render_file_overlays(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(qo) = &self.quick_open {
            out.push(self.render_quick_open(qo, theme, cx));
        }
        if let Some(edit) = self.file_ops.edit.as_ref().filter(|e| !e.in_tree) {
            out.push(self.render_name_dialog(edit, theme, cx));
        }
        if let Some(menu) = &self.file_ops.menu {
            out.push(self.render_tree_menu(menu, theme, cx));
        }
        if let Some(prompt) = &self.file_ops.trash {
            out.push(self.render_trash_prompt(prompt, theme, cx));
        }
        out
    }

    /// A right click (or a long press) on a tree row opens its menu there.
    fn tree_menu_listener(
        &self,
        target: TreeTarget,
        cx: &mut Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            window.focus(&this.focus_handle);
            this.open_tree_menu(target.clone(), event.position, cx);
        })
    }

    fn open_tree_menu(
        &mut self,
        target: TreeTarget,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        self.palette_open = false;
        self.quick_open = None;
        self.file_ops.edit = None;
        if matches!(
            self.active_input,
            ActiveInput::Palette | ActiveInput::Panel(PanelInput::QuickOpen | PanelInput::Name)
        ) {
            self.active_input = ActiveInput::Editor;
        }
        let removable =
            matches!(&target, TreeTarget::Root(p) if self.roots.iter().any(|r| &r.path == p));
        let active = self.doc.path.as_deref() == Some(target.path());
        let (items, actions) = tree_menu_rows(&target, removable, active);
        self.file_ops.menu = Some(TreeMenu {
            target,
            position,
            items,
            actions,
            highlighted: None,
        });
        cx.notify();
    }

    fn choose_tree_menu_item(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.file_ops.menu.take() else {
            return;
        };
        cx.notify();
        let Some(action) = menu.actions.get(idx).copied().flatten() else {
            return;
        };
        let target = menu.target;
        let path = target.path().to_path_buf();
        let is_dir = !matches!(target, TreeTarget::File(_));
        match action {
            TreeAction::Open => {
                self.active_input = ActiveInput::Editor;
                self.open_path(path, cx);
            }
            TreeAction::NewFile => self.start_name_edit(
                NameKind::NewFile {
                    dir: target.folder(),
                },
                cx,
            ),
            TreeAction::NewFolder => self.start_name_edit(
                NameKind::NewFolder {
                    dir: target.folder(),
                },
                cx,
            ),
            TreeAction::Rename => self.start_name_edit(NameKind::Rename { path, is_dir }, cx),
            TreeAction::Trash => self.ask_trash(path, is_dir, cx),
            TreeAction::Reveal => self.reveal_in_file_manager(&path, cx),
            TreeAction::CopyPath => self.copy_path(&path, cx),
            TreeAction::RemoveRoot => self.remove_root(&path, cx),
        }
    }

    fn render_tree_menu(
        &self,
        menu: &TreeMenu,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let weak_select = cx.entity().downgrade();
        let weak_highlight = cx.entity().downgrade();
        let panel = fl_menu(
            "tree-menu",
            &menu.items,
            menu.highlighted,
            theme,
            move |idx, _window, cx| {
                let _ = weak_select.update(cx, |this, cx| this.choose_tree_menu_item(*idx, cx));
            },
            move |idx, _window, cx| {
                let _ = weak_highlight.update(cx, |this, cx| {
                    if let Some(menu) = this.file_ops.menu.as_mut() {
                        menu.highlighted = *idx;
                        cx.notify();
                    }
                });
            },
        );
        // A layer under the menu closes it on a click or scroll elsewhere.
        // Right clicks pass through, so one elsewhere opens a menu there.
        deferred(
            div()
                .id("tree-menu-layer")
                .absolute()
                .inset_0()
                .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.file_ops.menu = None;
                    if event.button != MouseButton::Right {
                        cx.stop_propagation();
                    }
                    cx.notify();
                }))
                .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                    this.file_ops.menu = None;
                    cx.notify();
                }))
                .child(
                    anchored()
                        .position(menu.position)
                        .snap_to_window_with_margin(px(8.0))
                        .child(panel),
                ),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// Opens the name field for `kind`: in the tree when it can show the
    /// row, or else as a small dialog.
    fn start_name_edit(&mut self, kind: NameKind, cx: &mut Context<Self>) {
        let (anchor, new_entry) = match &kind {
            NameKind::NewFile { dir } | NameKind::NewFolder { dir } => (dir.clone(), true),
            NameKind::Rename { path, .. } => (path.clone(), false),
        };
        let in_tree = self.show_in_tree(&anchor, new_entry);
        let input = match &kind {
            NameKind::Rename { path, is_dir } => {
                let name = display_name(path);
                let mut buffer = TextBuffer::from_text(name.as_str());
                let end = if *is_dir { name.len() } else { stem_len(&name) };
                buffer.select_range(0, end);
                buffer
            }
            _ => TextBuffer::new(),
        };
        self.palette_open = false;
        self.quick_open = None;
        self.file_ops.menu = None;
        self.file_ops.edit = Some(NameEdit {
            kind,
            input,
            error: None,
            anchor,
            in_tree,
            working: false,
            prefix: None,
        });
        self.active_input = ActiveInput::Panel(PanelInput::Name);
        cx.notify();
    }

    /// Opens the sidebar on the tree row for `anchor` (expanding the folders
    /// above it, and with `expand` it too). False when no tree lists it, or
    /// the sidebar is hidden by focus mode.
    fn show_in_tree(&mut self, anchor: &Path, expand: bool) -> bool {
        if self.focus_mode {
            return false;
        }
        let mut expand_dirs = Vec::new();
        let mut found = false;
        for root in self.roots.iter_mut().chain(self.implicit_root.iter_mut()) {
            if anchor == root.path {
                root.expanded = true;
                found = true;
                break;
            }
            let Ok(rel) = anchor.strip_prefix(&root.path) else {
                continue;
            };
            if !root.scan.entries.iter().any(|e| e.path == anchor) {
                continue;
            }
            root.expanded = true;
            let mut dir = root.path.clone();
            for part in rel.parent().into_iter().flat_map(Path::components) {
                dir.push(part);
                expand_dirs.push(dir.clone());
            }
            if expand {
                expand_dirs.push(anchor.to_path_buf());
            }
            found = true;
            break;
        }
        if found {
            self.expanded_dirs.extend(expand_dirs);
            self.sidebar_open = true;
            self.file_search.open = false;
        }
        found
    }

    fn name_edit_key(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        let key = canonical_key(&ks.key);
        match key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.cancel_name_edit(cx);
                return true;
            }
            "enter" => {
                cx.stop_propagation();
                self.commit_name_edit(cx);
                return true;
            }
            _ => {}
        }
        let Some(edit) = self.file_ops.edit.as_mut() else {
            return false;
        };
        if edit.working {
            cx.stop_propagation();
            return true;
        }
        let before = edit.input.as_str().to_owned();
        if edit.input.handle_keystroke(ks, false, false, cx) == InputKeyOutcome::Ignored {
            return false;
        }
        cx.stop_propagation();
        if edit.input.as_str() != before {
            edit.error = None;
        }
        cx.notify();
        true
    }

    fn cancel_name_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.file_ops.edit.take() else {
            return;
        };
        self.active_input = ActiveInput::Editor;
        if let (Some(_), NameKind::NewFile { dir }) = (&edit.prefix, &edit.kind) {
            self.set_notice(
                format!(
                    "The folder {} is empty, so the sidebar doesn't list it",
                    display_name(dir)
                ),
                cx,
            );
        }
        cx.notify();
    }

    /// Checks the typed name and starts the operation off the UI thread.
    fn commit_name_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.file_ops.edit.as_ref() else {
            return;
        };
        if edit.working {
            return;
        }
        let typed = edit.input.as_str().to_owned();
        let job = match edit.kind.clone() {
            NameKind::NewFile { dir } => document_name(&typed)
                .map(|name| Job::NewFile { dir, name })
                .map_err(|e| e.to_string()),
            NameKind::NewFolder { dir } => check_name(&typed)
                .map(|name| Job::NewFolder {
                    dir,
                    name: name.to_string(),
                })
                .map_err(|e| e.to_string()),
            NameKind::Rename { path, is_dir } => match check_name(&typed) {
                Err(err) => Err(err.to_string()),
                Ok(name) if path.file_name().is_some_and(|n| n == name) => {
                    // Nothing to change.
                    self.cancel_name_edit(cx);
                    return;
                }
                Ok(name) => {
                    let to = path.with_file_name(name);
                    // A document opened for a file not written yet holds
                    // that name.
                    if self
                        .all_docs()
                        .any(|d| d.path.as_ref().is_some_and(|p| p.starts_with(&to)))
                    {
                        Err(format!("“{name}” is open in Edit but not saved yet"))
                    } else {
                        Ok(Job::Rename {
                            from: path,
                            to,
                            is_dir,
                        })
                    }
                }
            },
        };
        let Some(edit) = self.file_ops.edit.as_mut() else {
            return;
        };
        let job = match job {
            Ok(job) => job,
            Err(msg) => {
                edit.error = Some(msg);
                cx.notify();
                return;
            }
        };
        edit.working = true;
        edit.error = None;
        cx.notify();
        let run = job.clone();
        let task = cx.background_spawn(async move { run.run() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.finish_name_job(job, result, cx));
        })
        .detach();
    }

    fn finish_name_job(
        &mut self,
        job: Job,
        result: std::io::Result<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let path = match result {
            Ok(path) => path,
            Err(err) => {
                let msg = io_message(&err, &job.name());
                match self.file_ops.edit.as_mut() {
                    Some(edit) => {
                        edit.working = false;
                        edit.error = Some(msg);
                    }
                    None => self.set_notice(msg, cx),
                }
                return;
            }
        };
        let name = job.name();
        match job {
            Job::Rename { from, to, is_dir } => {
                self.end_name_edit();
                self.after_rename(&from, &to, is_dir, cx);
                self.set_notice(format!("Renamed {} to {name}", display_name(&from)), cx);
            }
            Job::NewFile { .. } => {
                self.end_name_edit();
                self.rescan_roots_holding(&path, cx);
                self.open_path(path, cx);
                self.set_notice(format!("Created {name}"), cx);
            }
            Job::NewFolder { .. } => {
                self.rescan_roots_holding(&path, cx);
                // Straight on to the folder's first document: the tree
                // lists only folders with Markdown in them.
                match self.file_ops.edit.as_mut() {
                    Some(edit) => {
                        edit.kind = NameKind::NewFile { dir: path };
                        edit.prefix = Some(format!("{name}/"));
                        edit.input.clear();
                        edit.working = false;
                        edit.error = None;
                        self.set_notice(
                            format!("Created the folder {name}: name a document for it"),
                            cx,
                        );
                    }
                    None => self.set_notice(format!("Created the folder {name}"), cx),
                }
            }
        }
    }

    fn end_name_edit(&mut self) {
        if self.file_ops.edit.take().is_some()
            && self.active_input == ActiveInput::Panel(PanelInput::Name)
        {
            self.active_input = ActiveInput::Editor;
        }
    }

    /// `from` is now `to`: open documents in it, the recent files and the
    /// expanded folders follow it, and the tree and watches catch up.
    fn after_rename(&mut self, from: &Path, to: &Path, is_dir: bool, cx: &mut Context<Self>) {
        let moved: Vec<(DocId, PathBuf)> = self
            .all_docs()
            .filter_map(|d| {
                let path = d.path.as_ref()?;
                Some((d.id, moved_path(path, from, to)?))
            })
            .collect();
        for (id, path) in &moved {
            let hugo_site = detect_hugo_site(path);
            if let Some(doc) = self.doc_mut(*id) {
                doc.path = Some(path.clone());
                doc.set_hugo_site(hugo_site);
            }
        }
        self.sync_fm_buffers_from_doc(None);
        self.sync_hugo_site(cx);
        self.refresh_hugo_site_info(cx);
        let mut recent_moved = false;
        for path in &mut self.config.recent_files {
            if let Some(new) = moved_path(path, from, to) {
                *path = new;
                recent_moved = true;
            }
        }
        if recent_moved {
            self.persist_config();
        }
        if is_dir {
            self.expanded_dirs = std::mem::take(&mut self.expanded_dirs)
                .into_iter()
                .map(|p| moved_path(&p, from, to).unwrap_or(p))
                .collect();
        }
        self.sync_implicit_root(cx);
        self.reveal_active_in_tree();
        self.sync_watches();
        // The watcher may have seen the old name go first.
        for (id, _) in moved {
            self.check_doc_on_disk(id, cx);
        }
        self.rescan_roots_holding(to, cx);
    }

    pub(super) fn rescan_roots_holding(&mut self, path: &Path, cx: &mut Context<Self>) {
        let dirs: Vec<PathBuf> = self
            .all_roots()
            .filter(|r| path.starts_with(&r.path))
            .map(|r| r.path.clone())
            .collect();
        for dir in dirs {
            self.scan_root(&dir, cx);
        }
    }

    fn ask_trash(&mut self, path: PathBuf, is_dir: bool, cx: &mut Context<Self>) {
        let open = self
            .ordered_docs()
            .iter()
            .filter(|d| d.path.as_ref().is_some_and(|p| p.starts_with(&path)))
            .map(|d| d.short_path())
            .collect();
        self.palette_open = false;
        self.quick_open = None;
        self.file_ops.menu = None;
        if matches!(
            self.active_input,
            ActiveInput::Palette | ActiveInput::Panel(_)
        ) {
            self.active_input = ActiveInput::Editor;
        }
        self.file_ops.trash = Some(TrashPrompt {
            path,
            is_dir,
            choice: 0,
            open,
        });
        cx.notify();
    }

    fn confirm_trash(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.file_ops.trash.take() else {
            return;
        };
        let path = prompt.path;
        self.set_notice(format!("Moving {} to the Trash…", display_name(&path)), cx);
        let trash_path = path.clone();
        let task = cx.background_spawn(async move { move_to_trash(&trash_path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.finish_trash(&path, result, cx));
        })
        .detach();
    }

    fn finish_trash(&mut self, path: &Path, result: Result<(), String>, cx: &mut Context<Self>) {
        let name = display_name(path);
        if let Err(reason) = result {
            return self.set_notice(format!("Could not move {name} to the Trash: {reason}"), cx);
        }
        // Open documents from it keep their text, marked deleted on disk,
        // as when anything else removes their file.
        let gone: Vec<DocId> = self
            .all_docs()
            .filter(|d| d.path.as_ref().is_some_and(|p| p.starts_with(path)))
            .map(|d| d.id)
            .collect();
        for id in gone {
            if let Some(doc) = self.doc_mut(id) {
                doc.apply_disk_read(DiskRead::Missing);
            }
        }
        self.expanded_dirs.retain(|p| !p.starts_with(path));
        self.rescan_roots_holding(path, cx);
        self.set_notice(format!("Moved {name} to the Trash"), cx);
    }

    fn reveal_in_file_manager(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.reveal_path(path);
        self.set_notice(
            format!("Showing {} in the file manager", display_name(path)),
            cx,
        );
    }

    fn copy_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
        self.set_notice(format!("Copied the path of {}", display_name(path)), cx);
    }

    /// What the tree's rows get from here: a right click (or long press)
    /// opens the menu, the row the menu is for stays marked, and a row being
    /// renamed gives way to the field.
    pub(super) fn tree_row_hooks(
        &self,
        row: gpui::Stateful<gpui::Div>,
        target: TreeTarget,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let menu_on = self
            .file_ops
            .menu
            .as_ref()
            .is_some_and(|m| m.target == target);
        let renaming = self.renaming(target.path());
        row.when(menu_on, |d| d.bg(theme.hover))
            .when(renaming, |d| d.hidden())
            .on_mouse_down(MouseButton::Right, self.tree_menu_listener(target, cx))
    }

    /// Whether the tree row for `path` is replaced by the rename field.
    fn renaming(&self, path: &Path) -> bool {
        self.file_ops.edit.as_ref().is_some_and(|e| {
            e.in_tree && matches!(&e.kind, NameKind::Rename { path: p, .. } if p == path)
        })
    }

    /// The rename field in place of the tree row for `path`.
    pub(super) fn render_rename_field(
        &self,
        path: &Path,
        indent: f32,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.renaming(path) {
            return None;
        }
        let edit = self.file_ops.edit.as_ref()?;
        Some(self.render_tree_name_field(edit, indent, theme, cx))
    }

    /// The field for a new file or folder, under the tree row of `anchor`.
    pub(super) fn render_new_name_field(
        &self,
        anchor: &Path,
        indent: f32,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let edit = self.file_ops.edit.as_ref()?;
        if !edit.in_tree || edit.anchor != anchor || matches!(edit.kind, NameKind::Rename { .. }) {
            return None;
        }
        Some(self.render_tree_name_field(edit, indent, theme, cx))
    }

    fn placeholder(edit: &NameEdit) -> &'static str {
        match edit.kind {
            NameKind::NewFile { .. } => "File name (.md is added)",
            NameKind::NewFolder { .. } => "Folder name",
            NameKind::Rename { .. } => "New name",
        }
    }

    /// The box the name is typed in, with what goes before it.
    fn name_field_box(
        &self,
        edit: &NameEdit,
        font: f32,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let input = ActiveInput::Panel(PanelInput::Name);
        let focused = self.active_input == input;
        div()
            .relative()
            .w_full()
            .h(theme.sp(font + 14.0))
            .px(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .bg(theme.bg)
            .fl_field_edge(
                FieldState::focused(focused).error(edit.error.is_some()),
                theme,
            )
            .cursor(CursorStyle::IBeam)
            .map(|d| self.field_mouse_handlers(d, input, cx))
            .when_some(edit.prefix.clone(), |d, prefix| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_size(theme.sz(font))
                        .text_color(theme.mute)
                        .child(prefix),
                )
            })
            .child(div().flex_1().min_w_0().child(edit.input.render_content(
                Self::placeholder(edit),
                focused,
                false,
                false,
                font,
                font + 5.0,
                theme,
            )))
            .when(edit.error.is_some(), |d| d.child(fl_error_mark(theme)))
            .when(edit.working, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_size(theme.sz(11.0))
                        .text_color(theme.mute)
                        .child("…"),
                )
            })
    }

    fn render_tree_name_field(
        &self,
        edit: &NameEdit,
        indent: f32,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .pl(px(indent))
            .pr(px(10.0))
            .py(px(1.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            // Clicks in the field stay in it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.name_field_box(edit, 12.5, theme, cx))
            .when_some(edit.error.clone(), |d, err| {
                d.child(
                    div()
                        .text_size(theme.sz(11.5))
                        .text_color(theme.danger)
                        .child(err),
                )
            })
            .into_any_element()
    }

    /// The name field as a small dialog, when the tree can't show it.
    fn render_name_dialog(
        &self,
        edit: &NameEdit,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = match &edit.kind {
            NameKind::NewFile { dir } => format!("New document in {}", display_name(dir)),
            NameKind::NewFolder { dir } => format!("New folder in {}", display_name(dir)),
            NameKind::Rename { path, .. } => format!("Rename {}", display_name(path)),
        };
        let card = fl_panel(theme, true, true)
            .w(px(440.0))
            .max_w_full()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(theme.sz(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child(title),
            )
            .child(self.name_field_box(edit, 14.0, theme, cx))
            .when_some(edit.error.clone(), |d, err| {
                d.child(
                    div()
                        .text_size(theme.sz(12.5))
                        .text_color(theme.danger)
                        .child(err),
                )
            })
            .child(key_hints(&[("Enter", "save"), ("Esc", "cancel")], theme));
        div()
            .id("name-dialog-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.scrim)
            .flex()
            .flex_col()
            .items_center()
            .pt(px(96.0))
            .px(px(16.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel_name_edit(cx)),
            )
            .child(card)
            .into_any_element()
    }

    fn render_trash_prompt(
        &self,
        prompt: &TrashPrompt,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = display_name(&prompt.path);
        let detail = if prompt.is_dir {
            "The folder and everything in it go to the Trash, where you can restore them."
        } else {
            "You can restore it from the Trash."
        };
        let mut buttons = div().flex().flex_row().justify_end().gap(px(8.0));
        for (idx, (label, variant)) in [
            ("Move to Trash", ButtonVariant::Danger),
            ("Cancel", ButtonVariant::Ghost),
        ]
        .into_iter()
        .enumerate()
        {
            buttons = buttons.child(
                div()
                    .p(px(2.0))
                    .border_1()
                    .border_color(if idx == prompt.choice {
                        theme.sig
                    } else {
                        gpui::transparent_black()
                    })
                    .child(
                        fl_button(("trash-choice", idx), label, None, variant, theme).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if idx == 0 {
                                    this.confirm_trash(cx);
                                } else {
                                    this.file_ops.trash = None;
                                }
                                cx.notify();
                            }),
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
                    .child(format!("Move {name} to the Trash?")),
            )
            .child(
                div()
                    .text_size(theme.sz(13.0))
                    .text_color(theme.mute)
                    .child(detail),
            );
        if !prompt.open.is_empty() {
            let open = match prompt.open.as_slice() {
                [one] => format!(
                    "{one} is open: it stays open, marked deleted on disk, so you can still save it."
                ),
                many => format!(
                    "{} open documents in it stay open, marked deleted on disk, so you can still save them.",
                    many.len()
                ),
            };
            card = card.child(
                div()
                    .text_size(theme.sz(13.0))
                    .text_color(theme.mute)
                    .child(open),
            );
        }
        card = card.child(buttons).child(key_hints(
            &[("←→", "choose"), ("Enter", "confirm"), ("Esc", "cancel")],
            theme,
        ));
        div()
            .id("trash-scrim")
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
                cx.listener(|this, _, _, cx| {
                    this.file_ops.trash = None;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element()
    }
}

/// A right-aligned row of key hints: "Enter save · Esc cancel".
pub(super) fn key_hints(
    hints: &[(&'static str, &'static str)],
    theme: &FilamentTheme,
) -> gpui::Div {
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap(px(6.0))
        .text_size(theme.sz(11.0))
        .text_color(theme.mute);
    for (key, what) in hints {
        row = row.child(fl_kbd(*key, theme)).child(*what);
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(target: &TreeTarget, removable: bool, active: bool) -> Vec<String> {
        tree_menu_rows(target, removable, active)
            .0
            .iter()
            .map(|i| {
                if i.separator {
                    "—".to_string()
                } else {
                    i.label.to_string()
                }
            })
            .collect()
    }

    #[test]
    fn tree_menus_offer_what_each_row_allows() {
        let file = TreeTarget::File(PathBuf::from("/n/a.md"));
        assert_eq!(
            labels(&file, false, false),
            [
                "Open",
                "—",
                "New file…",
                "New folder…",
                "—",
                "Rename…",
                "Move to Trash…",
                "—",
                "Reveal in file manager",
                "Copy path"
            ]
        );
        let (items, actions) = tree_menu_rows(&file, false, true);
        let rename = actions
            .iter()
            .position(|a| *a == Some(TreeAction::Rename))
            .unwrap();
        assert_eq!(items[rename].kbd, Some("F2".into()));
        assert!(items.iter().all(|i| i.separator || i.is_selectable()));
        assert_eq!(items.len(), actions.len());

        // A workspace folder can't be renamed or trashed from here, but can
        // leave the sidebar.
        let root = TreeTarget::Root(PathBuf::from("/n"));
        let root_rows = labels(&root, true, false);
        assert!(
            !root_rows
                .iter()
                .any(|l| l == "Rename…" || l == "Move to Trash…")
        );
        assert_eq!(root_rows.last().unwrap(), "Remove folder from sidebar");
        assert!(
            !labels(&root, false, false)
                .iter()
                .any(|l| l.starts_with("Remove"))
        );
        assert!(
            labels(&TreeTarget::Dir(PathBuf::from("/n/d")), false, false)
                .iter()
                .any(|l| l == "Rename…")
        );
    }

    #[test]
    fn new_entries_go_in_the_rows_folder() {
        assert_eq!(
            TreeTarget::File(PathBuf::from("/n/posts/a.md")).folder(),
            PathBuf::from("/n/posts")
        );
        assert_eq!(
            TreeTarget::Dir(PathBuf::from("/n/posts")).folder(),
            PathBuf::from("/n/posts")
        );
    }

    #[test]
    fn renaming_selects_the_name_before_its_extension() {
        assert_eq!(stem_len("notes.md"), 5);
        assert_eq!(stem_len("archive.tar.md"), 11);
        assert_eq!(stem_len("README"), 6);
        assert_eq!(stem_len(".hidden"), 7);
    }

    #[test]
    fn errors_are_said_plainly() {
        let exists = std::io::Error::new(std::io::ErrorKind::AlreadyExists, "x");
        assert_eq!(io_message(&exists, "a.md"), "“a.md” already exists");
        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "x");
        assert_eq!(
            io_message(&denied, "a.md"),
            "You don't have permission to change this folder"
        );
    }

    #[test]
    fn jobs_create_and_rename_without_clobbering() {
        let dir = std::env::temp_dir().join(format!("edit-file-ops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let made = Job::NewFile {
            dir: dir.clone(),
            name: "a.md".into(),
        }
        .run()
        .unwrap();
        std::fs::write(&made, "keep").unwrap();
        let again = Job::NewFile {
            dir: dir.clone(),
            name: "a.md".into(),
        };
        let err = again.run().unwrap_err();
        assert_eq!(io_message(&err, &again.name()), "“a.md” already exists");
        let other = dir.join("b.md");
        std::fs::write(&other, "other").unwrap();
        let clobber = Job::Rename {
            from: made.clone(),
            to: other.clone(),
            is_dir: false,
        };
        assert!(clobber.run().is_err());
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "other");
        assert_eq!(std::fs::read_to_string(&made).unwrap(), "keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Leaves a file in this account's Recycle Bin, so it only runs when
    /// asked: `cargo test -p filament-edit recycle_bin -- --ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn recycle_bin_takes_only_the_named_file() {
        let dir =
            std::env::temp_dir().join(format!("filament-edit-recycle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("recycle me.md");
        let other = dir.join("keep.md");
        std::fs::write(&file, "bye").unwrap();
        std::fs::write(&other, "stay").unwrap();
        assert!(move_to_trash(Path::new("keep.md")).is_err());
        assert!(move_to_trash(&dir.join("*.md")).is_err());
        move_to_trash(&file).unwrap();
        assert!(!file.exists());
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
