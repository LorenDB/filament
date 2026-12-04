//! An open document: its text and undo history (in the editor), where it
//! lives on disk, and how the buffer relates to what is on disk now.

use filament_ui::MarkdownEditor;
use md_core::{AnalyzeOptions, HugoSite, detect_hugo_site};
use std::path::{Path, PathBuf};

pub type DocId = u64;

/// How a document outside a Hugo site is analyzed: no frontmatter.
const PLAIN_MARKDOWN: AnalyzeOptions = AnalyzeOptions { frontmatter: false };

/// How the file on disk relates to the document's last saved text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskState {
    /// Disk matches the last loaded/saved text (or the doc is untitled).
    InSync,
    /// A path was given for a file that has not been written yet.
    NotCreated,
    /// The file was removed or renamed away while open.
    Deleted,
    /// The file was changed by something else while the buffer had unsaved
    /// edits. Holds the new disk text so the person can pick a version.
    Changed(String),
}

/// What the person can say about a document's relation to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveStatus {
    /// The file holds exactly what the editor does.
    Saved,
    /// There are edits the file does not have.
    Unsaved,
    /// There is no file yet (a new document, or a path not written to), and
    /// nothing typed since.
    NotSaved,
    /// Someone else changed the file while this had unsaved edits.
    ChangedOnDisk,
    /// The file was removed or moved away.
    DeletedOnDisk,
}

impl SaveStatus {
    /// The title-bar button: its text says the state, or the action when
    /// there is something to save.
    pub fn button_label(self) -> &'static str {
        match self {
            Self::Saved => "Saved",
            Self::Unsaved => "Save",
            Self::NotSaved => "Not saved yet",
            Self::ChangedOnDisk => "Changed on disk",
            Self::DeletedOnDisk => "Deleted on disk",
        }
    }

    /// A phrase for the status bar, after the file's path.
    pub fn phrase(self) -> Option<&'static str> {
        match self {
            Self::Saved => None,
            Self::Unsaved => Some("unsaved changes"),
            Self::NotSaved => Some("not saved yet"),
            Self::ChangedOnDisk => Some("changed on disk"),
            Self::DeletedOnDisk => Some("deleted on disk"),
        }
    }

    /// Whether to draw attention to it.
    pub fn needs_attention(self) -> bool {
        !matches!(self, Self::Saved | Self::NotSaved)
    }
}

pub struct Document {
    pub id: DocId,
    pub path: Option<PathBuf>,
    /// 1 for "Untitled.md", 2 for "Untitled-2.md", and so on.
    pub untitled_index: usize,
    pub editor: MarkdownEditor,
    /// The text as last loaded from or written to disk.
    pub saved: String,
    pub disk: DiskState,
    pub frontmatter_collapsed: bool,
    /// The Hugo site the file is in. Set it with [`Document::set_hugo_site`]:
    /// frontmatter is recognized only in a Hugo site, and elsewhere a
    /// leading `---` or `+++` block is ordinary Markdown.
    pub hugo_site: Option<HugoSite>,
    /// When the unsaved changes were recovered from a snapshot after a
    /// crash: when that snapshot was taken, for the recovery banner.
    pub recovered_at: Option<String>,
}

impl Document {
    pub fn untitled(id: DocId, untitled_index: usize, text: &str) -> Self {
        Self {
            id,
            path: None,
            untitled_index,
            editor: MarkdownEditor::with_options(text, PLAIN_MARKDOWN),
            saved: text.to_string(),
            disk: DiskState::InSync,
            frontmatter_collapsed: false,
            hugo_site: None,
            recovered_at: None,
        }
    }

    pub fn from_disk(id: DocId, path: PathBuf, text: String) -> Self {
        Self {
            id,
            path: Some(path),
            untitled_index: 0,
            editor: MarkdownEditor::with_options(text.clone(), PLAIN_MARKDOWN),
            saved: text,
            disk: DiskState::InSync,
            frontmatter_collapsed: false,
            hugo_site: None,
            recovered_at: None,
        }
    }

    /// A document restored from a recovery snapshot: `text`, the unsaved
    /// changes, on top of `base`, the file as it was last loaded or saved
    /// (one Undo goes back to it). `disk` is the file as it is now (`None`
    /// for an untitled document); when it no longer holds `base`, it
    /// changed since the snapshot, and the document says so instead of
    /// letting a save overwrite it.
    pub fn recovered(
        id: DocId,
        path: Option<PathBuf>,
        untitled_index: usize,
        text: String,
        base: String,
        not_created: bool,
        disk: Option<DiskRead>,
    ) -> Self {
        let mut doc = match path {
            // The file already holds the recovered text: nothing is unsaved.
            Some(path) if matches!(&disk, Some(DiskRead::Text(now)) if *now == text) => {
                return Self::from_disk(id, path, text);
            }
            Some(path) => Self::from_disk(id, path, base),
            None => Self::untitled(id, untitled_index.max(1), &base),
        };
        doc.disk = match disk {
            None | Some(DiskRead::Failed) => DiskState::InSync,
            Some(DiskRead::Text(now)) if now == doc.saved => DiskState::InSync,
            Some(DiskRead::Text(now)) => DiskState::Changed(now),
            Some(DiskRead::Missing) if not_created => DiskState::NotCreated,
            Some(DiskRead::Missing) => DiskState::Deleted,
        };
        let buffer = &mut doc.editor.buffer;
        let len = buffer.as_str().len();
        buffer.replace_range_undoable(0..len, &text, 0, 0);
        buffer.clear_needs_reveal();
        doc.editor.reanalyze();
        doc
    }

    /// A document for a path that does not exist yet.
    pub fn not_created(id: DocId, path: PathBuf) -> Self {
        Self {
            disk: DiskState::NotCreated,
            ..Self::from_disk(id, path, String::new())
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.editor.buffer.as_str() != self.saved
    }

    /// Sets the Hugo site the document belongs to. Frontmatter is
    /// recognized only in a Hugo site; leaving one folds nothing away.
    pub fn set_hugo_site(&mut self, site: Option<HugoSite>) {
        let frontmatter = site.is_some();
        self.hugo_site = site;
        self.editor
            .set_analyze_options(AnalyzeOptions { frontmatter });
        if !frontmatter {
            self.frontmatter_collapsed = false;
        }
    }

    /// Looks for the Hugo site around the document's file (none for an
    /// untitled document) and sets it.
    pub fn detect_hugo_site(&mut self) {
        let site = self.path.as_deref().and_then(detect_hugo_site);
        self.set_hugo_site(site);
    }

    /// Whether frontmatter, and with it everything Edit does with it, is on
    /// for this document.
    pub fn in_hugo_site(&self) -> bool {
        self.hugo_site.is_some()
    }

    /// Closing this document would lose work.
    pub fn needs_save(&self) -> bool {
        self.is_dirty() || self.disk == DiskState::Deleted
    }

    /// An untitled document with nothing typed in it, which opening a file
    /// may replace instead of keeping alongside.
    pub fn is_pristine(&self) -> bool {
        self.path.is_none() && !self.is_dirty()
    }

    pub fn file_name(&self) -> String {
        match &self.path {
            Some(path) => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            None if self.untitled_index <= 1 => "Untitled.md".to_string(),
            None => format!("Untitled-{}.md", self.untitled_index),
        }
    }

    /// Where the document stands against its file, for the title bar and
    /// status bar.
    pub fn save_status(&self) -> SaveStatus {
        match &self.disk {
            DiskState::Changed(_) => SaveStatus::ChangedOnDisk,
            DiskState::Deleted => SaveStatus::DeletedOnDisk,
            DiskState::NotCreated | DiskState::InSync if self.is_dirty() => SaveStatus::Unsaved,
            DiskState::NotCreated => SaveStatus::NotSaved,
            DiskState::InSync if self.path.is_none() => SaveStatus::NotSaved,
            DiskState::InSync => SaveStatus::Saved,
        }
    }

    /// The window title: "name • — Filament Edit", with the dot while there
    /// is something to save.
    pub fn window_title(&self) -> String {
        let name = match &self.path {
            Some(_) => self.file_name(),
            None if self.untitled_index <= 1 => "Untitled".to_string(),
            None => format!("Untitled {}", self.untitled_index),
        };
        let marker = if self.needs_save() { " •" } else { "" };
        format!("{name}{marker} — Filament Edit")
    }

    /// The file name with its folder ("hello/index.md"), for messages that
    /// must say which of several same-named files is meant.
    pub fn short_path(&self) -> String {
        let folder = self
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name());
        match folder {
            Some(folder) => format!("{}/{}", folder.to_string_lossy(), self.file_name()),
            None => self.file_name(),
        }
    }

    /// Replaces the buffer with `text` from disk as one undoable edit,
    /// keeping the caret where it was (as far as the new text allows).
    pub fn reload_from(&mut self, text: String) {
        let buffer = &mut self.editor.buffer;
        let cursor = buffer.cursor().min(text.len());
        let len = buffer.as_str().len();
        buffer.replace_range_undoable(0..len, &text, cursor, cursor);
        buffer.clear_needs_reveal();
        self.saved = text;
        self.disk = DiskState::InSync;
        self.editor.reanalyze();
    }

    /// Records what was just read from disk, reloading the buffer when that
    /// cannot lose anything. Returns what happened, for a status message.
    pub fn apply_disk_read(&mut self, read: DiskRead) -> DiskOutcome {
        match read {
            DiskRead::Missing => match self.disk {
                DiskState::NotCreated | DiskState::Deleted => DiskOutcome::Unchanged,
                _ => {
                    self.disk = DiskState::Deleted;
                    DiskOutcome::Deleted
                }
            },
            DiskRead::Failed => DiskOutcome::Unchanged,
            DiskRead::Text(text) => {
                if text == self.editor.buffer.as_str() {
                    // Disk now holds exactly what is in the editor (our own
                    // save, or the other program made the same change).
                    let changed = self.saved != text || self.disk != DiskState::InSync;
                    self.saved = text;
                    self.disk = DiskState::InSync;
                    if changed {
                        DiskOutcome::Synced
                    } else {
                        DiskOutcome::Unchanged
                    }
                } else if text == self.saved {
                    let was = std::mem::replace(&mut self.disk, DiskState::InSync);
                    if was == DiskState::InSync {
                        DiskOutcome::Unchanged
                    } else {
                        DiskOutcome::Synced
                    }
                } else if !self.is_dirty() {
                    self.reload_from(text);
                    DiskOutcome::Reloaded
                } else if self.disk == DiskState::Changed(text.clone()) {
                    DiskOutcome::Unchanged
                } else {
                    self.disk = DiskState::Changed(text);
                    DiskOutcome::Conflict
                }
            }
        }
    }
}

/// The result of reading an open document's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskRead {
    Text(String),
    Missing,
    /// Unreadable for some other reason (permissions, not UTF-8, …); the
    /// document is left alone.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskOutcome {
    Unchanged,
    /// Disk caught up with the buffer, or a stale warning was cleared.
    Synced,
    /// The buffer had no unsaved edits and was replaced with the disk text.
    Reloaded,
    /// Disk changed under unsaved edits; the person must choose.
    Conflict,
    Deleted,
}

/// Reads a Markdown file the way the editor holds it (LF line endings).
pub fn read_markdown_file(path: &Path) -> std::io::Result<String> {
    std::fs::read_to_string(path).map(|raw| raw.replace("\r\n", "\n"))
}

pub fn read_disk(path: &Path) -> DiskRead {
    match read_markdown_file(path) {
        Ok(text) => DiskRead::Text(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => DiskRead::Missing,
        Err(_) => DiskRead::Failed,
    }
}

/// The document to show after `closing` is closed: the next one in the list,
/// or the previous one when it was last. `None` when it was the only one.
pub fn neighbor_after_close(order: &[DocId], closing: DocId) -> Option<DocId> {
    let pos = order.iter().position(|&id| id == closing)?;
    order
        .get(pos + 1)
        .or_else(|| pos.checked_sub(1).and_then(|p| order.get(p)))
        .copied()
}

/// The document `step` places away from `current`, wrapping around.
pub fn cycle(order: &[DocId], current: DocId, step: isize) -> Option<DocId> {
    let pos = order.iter().position(|&id| id == current)? as isize;
    let len = order.len() as isize;
    let next = (pos + step).rem_euclid(len) as usize;
    (order[next] != current).then(|| order[next])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document::from_disk(1, PathBuf::from("/notes/a.md"), text.to_string())
    }

    fn type_text(doc: &mut Document, text: &str) {
        let end = doc.editor.buffer.as_str().len();
        doc.editor.buffer.place_cursor(end, false);
        doc.editor.buffer.insert_str(text);
        doc.editor.reanalyze();
    }

    #[test]
    fn clean_document_reloads_when_disk_changes() {
        let mut d = doc("one\n");
        d.editor.buffer.place_cursor(2, false);
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("one\ntwo\n".into())),
            DiskOutcome::Reloaded
        );
        assert_eq!(d.editor.buffer.as_str(), "one\ntwo\n");
        assert_eq!(d.saved, "one\ntwo\n");
        assert_eq!(d.editor.buffer.cursor(), 2);
        assert!(!d.is_dirty());
        // The reload can be undone, which brings back unsaved state.
        assert!(d.editor.buffer.undo());
        assert!(d.is_dirty());
    }

    #[test]
    fn dirty_document_reports_conflict_instead_of_reloading() {
        let mut d = doc("one\n");
        type_text(&mut d, "mine\n");
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("theirs\n".into())),
            DiskOutcome::Conflict
        );
        assert_eq!(d.editor.buffer.as_str(), "one\nmine\n");
        assert_eq!(d.disk, DiskState::Changed("theirs\n".into()));
        // The same disk text again is not a new conflict.
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("theirs\n".into())),
            DiskOutcome::Unchanged
        );
        // Disk going back to what we last saved clears the warning.
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("one\n".into())),
            DiskOutcome::Synced
        );
        assert_eq!(d.disk, DiskState::InSync);
        assert!(d.is_dirty());
    }

    #[test]
    fn own_save_echo_is_ignored() {
        let mut d = doc("one\n");
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("one\n".into())),
            DiskOutcome::Unchanged
        );
        // Another program writing exactly our unsaved text syncs us up.
        type_text(&mut d, "two\n");
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("one\ntwo\n".into())),
            DiskOutcome::Synced
        );
        assert!(!d.is_dirty());
    }

    #[test]
    fn deletion_marks_document_as_needing_save() {
        let mut d = doc("one\n");
        assert!(!d.needs_save());
        assert_eq!(d.apply_disk_read(DiskRead::Missing), DiskOutcome::Deleted);
        assert!(d.needs_save());
        assert_eq!(d.apply_disk_read(DiskRead::Missing), DiskOutcome::Unchanged);
        // The file coming back with the same text clears it again.
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("one\n".into())),
            DiskOutcome::Synced
        );
        assert!(!d.needs_save());
    }

    #[test]
    fn not_yet_created_file_is_not_reported_deleted() {
        let mut d = Document::not_created(1, PathBuf::from("/notes/new.md"));
        assert_eq!(d.apply_disk_read(DiskRead::Missing), DiskOutcome::Unchanged);
        assert!(!d.needs_save());
    }

    #[test]
    fn untitled_names_and_pristine_state() {
        let mut d = Document::untitled(1, 1, "");
        assert_eq!(d.file_name(), "Untitled.md");
        assert!(d.is_pristine());
        type_text(&mut d, "x");
        assert!(!d.is_pristine());
        assert_eq!(Document::untitled(2, 3, "").file_name(), "Untitled-3.md");
        assert_eq!(d.short_path(), "Untitled.md");
        let bundled = Document::from_disk(3, PathBuf::from("/s/hello/index.md"), String::new());
        assert_eq!(bundled.short_path(), "hello/index.md");
    }

    #[test]
    fn recovered_document_holds_the_unsaved_text_over_the_file() {
        let path = || Some(PathBuf::from("/notes/a.md"));
        let recover = |disk: Option<DiskRead>| {
            Document::recovered(
                1,
                path(),
                0,
                "base\nmine\n".into(),
                "base\n".into(),
                false,
                disk,
            )
        };

        // The file is as it was: the changes are simply unsaved.
        let mut d = recover(Some(DiskRead::Text("base\n".into())));
        assert_eq!(d.editor.buffer.as_str(), "base\nmine\n");
        assert_eq!(d.saved, "base\n");
        assert_eq!(d.disk, DiskState::InSync);
        assert!(d.needs_save());
        assert!(d.editor.buffer.undo());
        assert_eq!(d.editor.buffer.as_str(), "base\n");

        // The file changed since: the person chooses, as for any conflict.
        let mut d = recover(Some(DiskRead::Text("theirs\n".into())));
        assert_eq!(d.disk, DiskState::Changed("theirs\n".into()));
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("theirs\n".into())),
            DiskOutcome::Unchanged
        );
        assert_eq!(d.editor.buffer.as_str(), "base\nmine\n");

        // The file is gone.
        assert_eq!(recover(Some(DiskRead::Missing)).disk, DiskState::Deleted);
        let new_file = Document::recovered(
            1,
            path(),
            0,
            "draft".into(),
            String::new(),
            true,
            Some(DiskRead::Missing),
        );
        assert_eq!(new_file.disk, DiskState::NotCreated);
        assert!(new_file.needs_save());

        // The text made it to disk after all.
        let saved = recover(Some(DiskRead::Text("base\nmine\n".into())));
        assert!(!saved.needs_save());
    }

    #[test]
    fn recovered_untitled_document() {
        let d = Document::recovered(4, None, 2, "scratch".into(), String::new(), false, None);
        assert_eq!(d.file_name(), "Untitled-2.md");
        assert_eq!(d.disk, DiskState::InSync);
        assert!(d.needs_save());
        assert!(!d.is_pristine());
    }

    #[test]
    fn neighbor_and_cycle() {
        let order = [10, 20, 30];
        assert_eq!(neighbor_after_close(&order, 10), Some(20));
        assert_eq!(neighbor_after_close(&order, 20), Some(30));
        assert_eq!(neighbor_after_close(&order, 30), Some(20));
        assert_eq!(neighbor_after_close(&[10], 10), None);
        assert_eq!(neighbor_after_close(&order, 99), None);

        assert_eq!(cycle(&order, 10, 1), Some(20));
        assert_eq!(cycle(&order, 30, 1), Some(10));
        assert_eq!(cycle(&order, 10, -1), Some(30));
        assert_eq!(cycle(&[10], 10, 1), None);
    }

    #[test]
    fn save_status_tells_the_truth() {
        let mut d = doc("one\n");
        assert_eq!(d.save_status(), SaveStatus::Saved);
        type_text(&mut d, "two\n");
        assert_eq!(d.save_status(), SaveStatus::Unsaved);
        // Changed under unsaved edits.
        assert_eq!(
            d.apply_disk_read(DiskRead::Text("other\n".into())),
            DiskOutcome::Conflict
        );
        assert_eq!(d.save_status(), SaveStatus::ChangedOnDisk);
        assert!(d.save_status().needs_attention());

        let mut gone = doc("one\n");
        gone.apply_disk_read(DiskRead::Missing);
        assert_eq!(gone.save_status(), SaveStatus::DeletedOnDisk);

        // Nothing is on disk for a new document, typed in or not.
        let mut new = Document::untitled(2, 1, "");
        assert_eq!(new.save_status(), SaveStatus::NotSaved);
        assert!(!new.save_status().needs_attention());
        type_text(&mut new, "hello");
        assert_eq!(new.save_status(), SaveStatus::Unsaved);
        let sample = Document::untitled(3, 2, "# Sample\n");
        assert_eq!(sample.save_status(), SaveStatus::NotSaved);
        let mut fresh = Document::not_created(4, PathBuf::from("/notes/new.md"));
        assert_eq!(fresh.save_status(), SaveStatus::NotSaved);
        type_text(&mut fresh, "x");
        assert_eq!(fresh.save_status(), SaveStatus::Unsaved);

        // Recovered text is unsaved; so is a reload that was undone.
        let rec = Document::recovered(
            5,
            Some(PathBuf::from("/notes/r.md")),
            0,
            "new text".into(),
            "old".into(),
            false,
            Some(DiskRead::Text("old".into())),
        );
        assert_eq!(rec.save_status(), SaveStatus::Unsaved);
    }

    #[test]
    fn window_title_names_the_file() {
        let mut d = doc("one\n");
        assert_eq!(d.window_title(), "a.md — Filament Edit");
        type_text(&mut d, "two");
        assert_eq!(d.window_title(), "a.md • — Filament Edit");
        assert_eq!(
            Document::untitled(2, 1, "").window_title(),
            "Untitled — Filament Edit"
        );
        assert_eq!(
            Document::untitled(2, 3, "").window_title(),
            "Untitled 3 — Filament Edit"
        );
        let mut gone = doc("x");
        gone.apply_disk_read(DiskRead::Missing);
        assert_eq!(gone.window_title(), "a.md • — Filament Edit");
    }

    #[test]
    fn frontmatter_activates_only_in_a_hugo_site() {
        let text = "+++\ntitle = \"Hello\"\ndraft = true\n+++\n\n# Body\n";
        let mut d = Document::from_disk(1, PathBuf::from("/notes/a.md"), text.into());
        assert!(!d.in_hugo_site());
        assert!(d.editor.doc.frontmatter.is_none());

        d.set_hugo_site(Some(HugoSite {
            root: PathBuf::from("/site"),
            name: "site".into(),
            config_file: PathBuf::from("/site/hugo.toml"),
        }));
        assert!(d.in_hugo_site());
        assert!(d.editor.doc.frontmatter.is_some());
        d.frontmatter_collapsed = true;

        d.set_hugo_site(None);
        assert!(!d.in_hugo_site());
        assert!(d.editor.doc.frontmatter.is_none());
        assert!(!d.frontmatter_collapsed);
    }
}
