//! Keeping the person's work across crashes and restarts.
//!
//! While a document has unsaved changes, a copy of it goes to this
//! instance's recovery folder a couple of seconds after the last edit
//! (`md_core::recovery`), and the session (open documents and folders,
//! carets, scroll positions) is kept up to date (`md_core::session`). The
//! writing happens on a thread of its own, in order. A save, a discard or a
//! revert removes the copy at once, and a normal exit removes the folder.
//!
//! At launch, a window started without files to open reopens the last
//! session, and copies left by an Edit that did not exit normally come back
//! as documents with unsaved changes, with a banner saying so.

use super::{ActiveInput, EditApp, FolderRoot, display_name};
use crate::document::{DiskState, DocId, Document, read_disk, read_markdown_file};
use crate::workspace::normalize_path;
use filament_ui::{
    ButtonVariant, FilamentTheme, StatusKind, ThemePreference, clamp_zoom_percent, fl_button,
    fl_status_square,
};
use gpui::{AnyElement, Context, Task, div, point, prelude::*, px};
use md_core::EditorConfig;
use md_core::recovery::{Recovered, RecoveryStore, Snapshot, find_orphans, new_key, recovery_dir};
use md_core::session::{Session, SessionDocument, SessionFolder, clamp_offset};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long after the last edit unsaved text is copied.
const SNAPSHOT_DELAY: Duration = Duration::from_secs(2);
/// Longest an edit waits for its copy while edits keep coming.
const SNAPSHOT_MAX_DELAY: Duration = Duration::from_secs(10);
/// Window size changes are saved once resizing pauses this long.
const CONFIG_SAVE_DELAY: Duration = Duration::from_millis(500);
/// How long the launch notice (recovered or missing documents) shows.
const LAUNCH_NOTICE: Duration = Duration::from_secs(8);

/// Work for the writer thread.
enum Op {
    Put(Snapshot),
    Remove(String),
    Session(Session),
    Flush(mpsc::Sender<()>),
    /// Removes this instance's recovery folder: the app is exiting normally.
    Finish,
}

/// The thread that writes snapshots and the session, so the UI never waits
/// on the disk.
struct Writer {
    ops: mpsc::Sender<Op>,
    thread: std::thread::JoinHandle<()>,
    /// The last write that failed, for a notice.
    error: Arc<Mutex<Option<String>>>,
}

impl Writer {
    fn start(store: Option<RecoveryStore>, session_path: Option<PathBuf>) -> Option<Self> {
        if store.is_none() && session_path.is_none() {
            return None;
        }
        let (ops, queue) = mpsc::channel::<Op>();
        let error = Arc::new(Mutex::new(None));
        let thread_error = Arc::clone(&error);
        let thread = std::thread::Builder::new()
            .name("edit-recovery".into())
            .spawn(move || {
                let mut store = store;
                for op in queue {
                    let result = match op {
                        Op::Put(snapshot) => store.as_mut().map_or(Ok(()), |s| s.put(&snapshot)),
                        Op::Remove(key) => store.as_mut().map_or(Ok(()), |s| s.remove(&key)),
                        Op::Session(session) => session_path
                            .as_deref()
                            .map_or(Ok(()), |path| session.save_to(path)),
                        Op::Flush(done) => {
                            let _ = done.send(());
                            Ok(())
                        }
                        Op::Finish => store.take().map_or(Ok(()), RecoveryStore::discard),
                    };
                    if let Err(err) = result
                        && let Ok(mut slot) = thread_error.lock()
                    {
                        *slot = Some(err.to_string());
                    }
                }
            })
            .ok()?;
        Some(Self { ops, thread, error })
    }

    fn send(&self, op: Op) {
        let _ = self.ops.send(op);
    }

    /// Waits until everything sent so far is written.
    fn flush(&self) -> bool {
        let (done, wait) = mpsc::channel();
        self.send(Op::Flush(done));
        wait.recv_timeout(Duration::from_secs(10)).is_ok()
    }

    fn take_error(&self) -> Option<String> {
        self.error.lock().ok()?.take()
    }

    /// Writes what is queued, removes the recovery folder, and waits.
    fn finish(self) {
        self.send(Op::Finish);
        drop(self.ops);
        let _ = self.thread.join();
    }
}

/// What the app keeps across crashes and restarts, and when it last wrote it.
#[derive(Default)]
pub(super) struct Persistence {
    /// `None` when nothing is kept (demo mode, or no state folder).
    writer: Option<Writer>,
    /// This instance's recovery folder.
    recovery_dir: Option<PathBuf>,
    /// Set when this window keeps the session: it was started without files
    /// to open, and `restore_session` is on.
    keeps_session: bool,
    /// Each document's snapshot key.
    keys: HashMap<DocId, String>,
    /// A fingerprint of what is stored for each document that has a
    /// snapshot.
    written: HashMap<DocId, u64>,
    /// The active document's text when last looked at, to tell an edit from
    /// other updates.
    seen: Option<(DocId, String)>,
    /// A fingerprint of the open documents and folders when last looked at.
    layout: u64,
    session_written: Option<Session>,
    /// When the oldest change not written yet was made.
    pending_since: Option<Instant>,
    timer: Option<Task<()>>,
}

impl Persistence {
    fn start(keeps_session: bool) -> Self {
        let store = recovery_dir().and_then(|root| match RecoveryStore::create(&root) {
            Ok(store) => Some(store),
            Err(err) => {
                eprintln!(
                    "filament-edit: unsaved changes will not be kept for recovery: {}: {err}",
                    root.display()
                );
                None
            }
        });
        let recovery_dir = store.as_ref().map(|s| s.dir().to_path_buf());
        let session_path = Session::path().filter(|_| keeps_session);
        Self {
            writer: Writer::start(store, session_path),
            recovery_dir,
            keeps_session,
            ..Self::default()
        }
    }

    fn key_for(&mut self, id: DocId) -> Option<String> {
        let dir = self.recovery_dir.as_deref()?;
        Some(
            self.keys
                .entry(id)
                .or_insert_with(|| new_key(dir, id))
                .clone(),
        )
    }

    /// Notes the active document's text; true when it changed since the
    /// last look.
    fn note_text(&mut self, id: DocId, text: &str) -> bool {
        match &mut self.seen {
            Some((seen_id, seen)) if *seen_id == id => {
                if seen == text {
                    return false;
                }
                seen.clear();
                seen.push_str(text);
                true
            }
            _ => {
                self.seen = Some((id, text.to_string()));
                false
            }
        }
    }
}

/// What a document's snapshot would hold, to tell whether it changed.
fn fingerprint(doc: &Document) -> u64 {
    let mut hasher = DefaultHasher::new();
    doc.editor.buffer.as_str().hash(&mut hasher);
    doc.saved.hash(&mut hasher);
    doc.path.hash(&mut hasher);
    doc.untitled_index.hash(&mut hasher);
    (doc.disk == DiskState::NotCreated).hash(&mut hasher);
    hasher.finish()
}

/// When a snapshot was taken, as the recovery banner shows it.
fn snapshot_time_label(saved_at: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_opt(saved_at, 0).single() else {
        return "an earlier session".to_string();
    };
    if at.date_naive() == Local::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%b %-d, %H:%M").to_string()
    }
}

/// Puts the caret, selection and scroll position back as they were.
fn restore_view(doc: &mut Document, saved: &SessionDocument) {
    let buffer = &mut doc.editor.buffer;
    let anchor = clamp_offset(buffer.as_str(), saved.anchor);
    let cursor = clamp_offset(buffer.as_str(), saved.cursor);
    buffer.select_range(anchor, cursor);
    buffer.clear_needs_reveal();
    doc.editor
        .scroll
        .set_offset(point(px(0.0), px(-saved.scroll_y)));
}

impl EditApp {
    /// Opens what the window starts with: the files and folders named on
    /// the command line, or else the last session; and in both cases any
    /// unsaved changes a crash left behind.
    pub(super) fn open_at_launch(
        &mut self,
        paths: Vec<PathBuf>,
        demo_mode: bool,
        cx: &mut Context<Self>,
    ) {
        let from_session = paths.is_empty();
        let restore = !demo_mode && self.config.restore_session;
        let session = restore
            .then(Session::path)
            .flatten()
            .and_then(|path| Session::load_from(&path));
        if !demo_mode {
            self.persistence = Persistence::start(restore && from_session);
        }
        let mut orphans = match (demo_mode, recovery_dir()) {
            (false, Some(root)) => find_orphans(&root, self.persistence.recovery_dir.as_deref()),
            _ => Default::default(),
        };
        let mut recovered = std::mem::take(&mut orphans.recovered);
        let mut restored: Vec<DocId> = Vec::new();
        let mut missing: Vec<PathBuf> = Vec::new();

        if let Some(session) = &session {
            self.reopen_folders(session, cx);
            if from_session {
                missing = self.reopen_documents(session, &mut recovered, &mut restored, cx);
            }
        }

        for path in paths {
            self.open_launch_path(path, cx);
        }

        for rec in recovered {
            if let Some(id) = self.add_recovered(rec, cx) {
                restored.push(id);
            }
        }
        // Show a recovered document, unless the person asked for a file.
        if from_session
            && !restored.contains(&self.doc.id)
            && let Some(&first) = restored.first()
        {
            self.activate_doc(first, cx);
        }
        self.on_active_doc_changed(cx);

        // Copy the recovered text into this instance's folder before the
        // crashed one's goes, so there is never a moment without a copy.
        if self.persistence.writer.is_some() {
            self.persist_now(cx);
            let safe = self.persistence.recovery_dir.is_some()
                && self
                    .persistence
                    .writer
                    .as_ref()
                    .is_some_and(|w| w.flush() && w.take_error().is_none());
            if safe || restored.is_empty() {
                orphans.remove();
            }
        }
        self.persistence
            .note_text(self.doc.id, self.doc.editor.buffer.as_str());
        self.persistence.layout = self.layout_fingerprint();

        if let Some(notice) = self.launch_notice(&restored, &missing) {
            self.status_notice = Some((notice, Instant::now() + LAUNCH_NOTICE));
        }
    }

    /// Opens a file or folder named on a command line: a folder into the
    /// sidebar, a file in the editor, and a file that does not exist yet as
    /// a new document that saving creates.
    fn open_launch_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = normalize_path(&path);
        if path.is_dir() {
            self.add_root(path, cx);
        } else if path.exists() {
            self.open_path(path, cx);
        } else if self.find_doc_by_path(&path).is_none() {
            let id = self.alloc_doc_id();
            let mut doc = Document::not_created(id, path);
            doc.detect_hugo_site();
            self.add_doc(doc, cx);
        }
    }

    /// Opens what a later launch of Edit asked for (see `instance.rs`).
    pub fn open_from_elsewhere(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        for path in paths {
            self.open_launch_path(path, cx);
        }
        self.active_input = ActiveInput::Editor;
        cx.notify();
    }

    fn reopen_folders(&mut self, session: &Session, cx: &mut Context<Self>) {
        for folder in &session.folders {
            let dir = normalize_path(&folder.path);
            if !dir.is_dir() || self.roots.iter().any(|r| r.path == dir) {
                continue;
            }
            let mut root = FolderRoot::new(dir.clone(), true);
            if root.hugo_site.is_some() {
                self.frontmatter_pane_open = true;
            }
            root.expanded = folder.expanded;
            self.roots.push(root);
            self.scan_root(&dir, cx);
        }
        self.expanded_dirs
            .extend(session.expanded_dirs.iter().map(|p| normalize_path(p)));
        self.sync_hugo_site(cx);
    }

    /// Reopens the session's documents in place of the empty Untitled one,
    /// taking each one's unsaved text from `recovered` when a crash left
    /// some. Returns the files that are gone.
    fn reopen_documents(
        &mut self,
        session: &Session,
        recovered: &mut Vec<Recovered>,
        restored: &mut Vec<DocId>,
        cx: &mut Context<Self>,
    ) -> Vec<PathBuf> {
        let mut docs: Vec<Document> = Vec::new();
        let mut active = 0;
        let mut missing = Vec::new();
        for (i, saved) in session.documents.iter().enumerate() {
            let take = |recovered: &mut Vec<Recovered>, matches: &dyn Fn(&Recovered) -> bool| {
                let pos = recovered.iter().position(matches)?;
                Some(recovered.remove(pos))
            };
            let mut doc = match (&saved.path, &saved.recovery_key) {
                (Some(path), _) => {
                    let path = normalize_path(path);
                    if docs.iter().any(|d| d.path.as_ref() == Some(&path)) {
                        continue;
                    }
                    let rec = take(recovered, &|r: &Recovered| {
                        r.entry.path.as_deref().map(normalize_path).as_ref() == Some(&path)
                    });
                    match rec {
                        Some(rec) => {
                            let id = self.alloc_doc_id();
                            let doc = self.recovered_document(id, rec);
                            if doc.recovered_at.is_some() {
                                restored.push(id);
                            }
                            doc
                        }
                        None => match read_markdown_file(&path) {
                            Ok(text) => {
                                let id = self.alloc_doc_id();
                                let mut doc = Document::from_disk(id, path.clone(), text);
                                doc.detect_hugo_site();
                                doc
                            }
                            Err(_) => {
                                missing.push(path);
                                continue;
                            }
                        },
                    }
                }
                (None, Some(key)) => match take(recovered, &|r: &Recovered| &r.entry.key == key) {
                    Some(rec) => {
                        let id = self.alloc_doc_id();
                        let doc = self.recovered_document(id, rec);
                        if doc.recovered_at.is_none() {
                            continue;
                        }
                        restored.push(id);
                        doc
                    }
                    None => continue,
                },
                (None, None) => continue,
            };
            if doc.hugo_site.is_some() {
                self.frontmatter_pane_open = true;
                doc.frontmatter_collapsed = doc.editor.doc.frontmatter.is_some();
            }
            restore_view(&mut doc, saved);
            if i == session.active {
                active = docs.len();
            }
            docs.push(doc);
        }
        if docs.is_empty() {
            return missing;
        }
        // At launch the editor holds only the empty Untitled document.
        self.doc_order = docs.iter().map(|d| d.id).collect();
        let shown = docs.remove(active.min(docs.len() - 1));
        self.doc = shown;
        self.background_docs = docs;
        self.on_active_doc_changed(cx);
        missing
    }

    /// The document a snapshot restores, numbered `id`.
    fn recovered_document(&mut self, id: DocId, rec: Recovered) -> Document {
        let path = rec.entry.path.as_deref().map(normalize_path);
        let disk = path.as_deref().map(read_disk);
        let mut doc = Document::recovered(
            id,
            path,
            rec.entry.untitled_index,
            rec.text,
            rec.base,
            rec.entry.not_created,
            disk,
        );
        if doc.path.is_some() {
            doc.detect_hugo_site();
        }
        if doc.needs_save() {
            doc.recovered_at = Some(snapshot_time_label(rec.entry.saved_at));
            // Later copies replace this one.
            self.persistence.keys.insert(id, rec.entry.key);
        }
        doc
    }

    /// Adds a recovered document the session did not list (or puts its
    /// text into the document already open for its file). Returns its id
    /// when it has unsaved changes to show.
    fn add_recovered(&mut self, rec: Recovered, cx: &mut Context<Self>) -> Option<DocId> {
        let open = rec
            .entry
            .path
            .as_deref()
            .map(normalize_path)
            .and_then(|path| self.find_doc_by_path(&path));
        if let Some(id) = open {
            let doc = self.recovered_document(id, rec);
            if !doc.needs_save() {
                return None;
            }
            if let Some(slot) = self.doc_mut(id) {
                *slot = doc;
            }
            return Some(id);
        }
        let id = self.alloc_doc_id();
        let mut doc = self.recovered_document(id, rec);
        if !doc.needs_save() {
            return None;
        }
        if doc.path.is_none()
            && self.all_docs().any(|d| {
                d.path.is_none() && !d.is_pristine() && d.untitled_index == doc.untitled_index
            })
        {
            doc.untitled_index = self.next_untitled_index();
        }
        if self.doc.is_pristine() && self.doc_order.len() == 1 {
            self.add_doc(doc, cx);
        } else {
            self.doc_order.push(id);
            self.background_docs.push(doc);
        }
        Some(id)
    }

    fn launch_notice(&self, restored: &[DocId], missing: &[PathBuf]) -> Option<String> {
        let docs: Vec<&Document> = restored.iter().filter_map(|&id| self.doc_ref(id)).collect();
        let changed = docs
            .iter()
            .filter(|d| matches!(d.disk, DiskState::Changed(_)))
            .count();
        match docs.as_slice() {
            [] => {}
            [doc] => {
                let at = doc.recovered_at.as_deref().unwrap_or_default();
                let mut msg = format!("Recovered unsaved changes to {} from {at}", doc.file_name());
                if changed > 0 {
                    msg.push_str(" (the file has changed on disk since)");
                }
                return Some(msg);
            }
            many => {
                let mut msg = format!("Recovered unsaved changes to {} documents", many.len());
                if changed > 0 {
                    msg.push_str(&format!(" ({changed} changed on disk since)"));
                }
                return Some(msg);
            }
        }
        match missing {
            [] => None,
            [one] => Some(format!(
                "{} from the last session is no longer there",
                display_name(one)
            )),
            many => Some(format!(
                "{} documents from the last session are no longer there",
                many.len()
            )),
        }
    }

    /// Called whenever the app updates: removes the snapshots of documents
    /// that no longer need one right away, and schedules a write after an
    /// edit or a change to what is open.
    pub(super) fn watch_for_changes(&mut self, cx: &mut Context<Self>) {
        if self.persistence.writer.is_none() {
            return;
        }
        self.remove_stale_snapshots();
        let edited = self
            .persistence
            .note_text(self.doc.id, self.doc.editor.buffer.as_str());
        let layout = self.layout_fingerprint();
        if edited || layout != self.persistence.layout {
            self.persistence.layout = layout;
            self.schedule_persist(cx);
        }
    }

    /// Forgets the snapshots of documents that were saved, reverted or
    /// closed, so a crash cannot bring back what the person dropped.
    fn remove_stale_snapshots(&mut self) {
        let stale: Vec<DocId> = self
            .persistence
            .written
            .keys()
            .copied()
            .filter(|&id| !self.doc_ref(id).is_some_and(Document::needs_save))
            .collect();
        for id in stale {
            self.persistence.written.remove(&id);
            let key = if self.doc_ref(id).is_some() {
                self.persistence.keys.get(&id).cloned()
            } else {
                self.persistence.keys.remove(&id)
            };
            if let (Some(writer), Some(key)) = (&self.persistence.writer, key) {
                writer.send(Op::Remove(key));
            }
        }
    }

    /// What is open, in order, and the folders, to notice changes to them.
    fn layout_fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.doc.id.hash(&mut hasher);
        for id in &self.doc_order {
            id.hash(&mut hasher);
            self.doc_ref(*id).map(|d| &d.path).hash(&mut hasher);
        }
        for root in &self.roots {
            root.path.hash(&mut hasher);
            root.expanded.hash(&mut hasher);
        }
        self.expanded_dirs.len().hash(&mut hasher);
        hasher.finish()
    }

    fn schedule_persist(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let since = *self.persistence.pending_since.get_or_insert(now);
        let delay = SNAPSHOT_DELAY.min((since + SNAPSHOT_MAX_DELAY).saturating_duration_since(now));
        self.persistence.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| this.persist_now(cx));
        }));
    }

    /// Writes a snapshot of every document with unsaved changes that
    /// differ from its last one, and the session if it changed.
    fn persist_now(&mut self, cx: &mut Context<Self>) {
        self.persistence.pending_since = None;
        self.persistence.timer = None;
        if self.persistence.writer.is_none() {
            return;
        }
        self.remove_stale_snapshots();
        let changed: Vec<(DocId, u64)> = self
            .all_docs()
            .filter(|d| d.needs_save())
            .map(|d| (d.id, fingerprint(d)))
            .filter(|(id, fp)| self.persistence.written.get(id) != Some(fp))
            .collect();
        for (id, fp) in changed {
            let Some(key) = self.persistence.key_for(id) else {
                break;
            };
            let Some(doc) = self.doc_ref(id) else {
                continue;
            };
            let snapshot = Snapshot {
                key,
                path: doc.path.clone(),
                untitled_index: doc.untitled_index,
                text: doc.editor.buffer.as_str().to_string(),
                base: doc.saved.clone(),
                not_created: doc.disk == DiskState::NotCreated,
            };
            if let Some(writer) = &self.persistence.writer {
                writer.send(Op::Put(snapshot));
            }
            self.persistence.written.insert(id, fp);
        }
        if self.persistence.keeps_session {
            let session = self.session_snapshot(false);
            if self.persistence.session_written.as_ref() != Some(&session) {
                if let Some(writer) = &self.persistence.writer {
                    writer.send(Op::Session(session.clone()));
                }
                self.persistence.session_written = Some(session);
            }
        }
        let error = self
            .persistence
            .writer
            .as_ref()
            .and_then(Writer::take_error);
        if let Some(err) = error {
            self.set_notice(
                format!("Could not keep a copy of unsaved changes: {err}"),
                cx,
            );
        }
    }

    /// The session as it is now. Untitled documents are listed by their
    /// snapshot, so only while they have one; `closing` leaves them out,
    /// since closing the window discards whatever was not saved.
    fn session_snapshot(&self, closing: bool) -> Session {
        let mut session = Session::default();
        for doc in self.ordered_docs() {
            let recovery_key = match &doc.path {
                Some(_) => None,
                None if closing => continue,
                None => match self.persistence.keys.get(&doc.id) {
                    Some(key) if self.persistence.written.contains_key(&doc.id) => {
                        Some(key.clone())
                    }
                    _ => continue,
                },
            };
            if doc.id == self.doc.id {
                session.active = session.documents.len();
            }
            let buffer = &doc.editor.buffer;
            session.documents.push(SessionDocument {
                path: doc.path.clone(),
                recovery_key,
                cursor: buffer.cursor(),
                anchor: buffer.anchor(),
                scroll_y: (-f32::from(doc.editor.scroll.offset().y)).max(0.0),
            });
        }
        session.folders = self
            .roots
            .iter()
            .map(|r| SessionFolder {
                path: r.path.clone(),
                expanded: r.expanded,
            })
            .collect();
        session.expanded_dirs = self.expanded_dirs.iter().cloned().collect();
        session.expanded_dirs.sort();
        session
    }

    /// The window is closing, with every change saved or discarded: saves
    /// the session and pending settings, and removes the snapshots.
    pub(super) fn finish_session(&mut self) {
        if self.config_save.take().is_some() {
            self.persist_config();
        }
        self.persistence.timer = None;
        let session = self
            .persistence
            .keeps_session
            .then(|| self.session_snapshot(true));
        if let Some(writer) = self.persistence.writer.take() {
            if let Some(session) = session {
                writer.send(Op::Session(session));
            }
            writer.finish();
        }
    }

    /// Saves the settings once window resizing pauses, rather than on every
    /// step of a drag.
    pub(super) fn schedule_config_save(&mut self, cx: &mut Context<Self>) {
        self.config_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CONFIG_SAVE_DELAY).await;
            let _ = this.update(cx, |this, _| {
                this.config_save = None;
                this.persist_config();
            });
        }));
    }

    /// Puts the recovered document back as the file has it (an untitled
    /// one, or one whose file is gone, is closed).
    fn discard_recovered(&mut self, cx: &mut Context<Self>) {
        self.doc.recovered_at = None;
        match (&self.doc.path, self.doc.disk.clone()) {
            (None, _) | (_, DiskState::Deleted) => self.force_close_doc(self.doc.id, cx),
            (Some(_), DiskState::Changed(text)) => self.doc.reload_from(text),
            (Some(_), disk) => {
                let base = self.doc.saved.clone();
                self.doc.reload_from(base);
                self.doc.disk = disk;
            }
        }
        self.sync_fm_buffers_from_doc(None);
        if self.find_open {
            self.recompute_find_matches();
        }
        self.set_notice("Discarded the recovered changes", cx);
    }

    pub(super) fn render_recovery_banner(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let at = self
            .doc
            .recovered_at
            .as_deref()
            .filter(|_| self.doc.needs_save())?;
        let changed = matches!(self.doc.disk, DiskState::Changed(_));
        let message = if changed {
            format!("Recovered unsaved changes from {at}. The file has changed on disk since then.")
        } else {
            format!(
                "Recovered unsaved changes from {at}. Filament Edit closed before they were saved."
            )
        };
        let mut buttons = Vec::new();
        if !changed {
            buttons.push(
                fl_button(
                    "recovered-save",
                    "Save",
                    Some("Ctrl+S".into()),
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.save_current(cx)))
                .into_any_element(),
            );
            buttons.push(
                fl_button(
                    "recovered-discard",
                    "Discard changes",
                    None,
                    ButtonVariant::Ghost,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.discard_recovered(cx)))
                .into_any_element(),
            );
        }
        buttons.push(
            fl_button(
                "recovered-dismiss",
                "Dismiss",
                None,
                ButtonVariant::Ghost,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.doc.recovered_at = None;
                cx.notify();
            }))
            .into_any_element(),
        );
        Some(banner(StatusKind::Warning, message, buttons, theme))
    }

    /// Says that the settings file could not be read, while it cannot.
    pub(super) fn render_settings_banner(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let err = self.config.load_error()?;
        let path = EditorConfig::config_path()?;
        let message = format!(
            "Your settings in {} could not be read ({err}). Filament Edit is using its \
             defaults and will not change the file until it can read it.",
            path.display()
        );
        let buttons = vec![
            fl_button(
                "settings-open",
                "Open settings file",
                None,
                ButtonVariant::Secondary,
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_path(path.clone(), cx)))
            .into_any_element(),
            fl_button(
                "settings-reload",
                "Reload settings",
                None,
                ButtonVariant::Ghost,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| this.reload_settings(cx)))
            .into_any_element(),
        ];
        Some(banner(StatusKind::Error, message, buttons, theme))
    }

    /// Reads the settings file again (after the person fixed it) and applies
    /// it.
    fn reload_settings(&mut self, cx: &mut Context<Self>) {
        let fresh = EditorConfig::load();
        if let Some(err) = fresh.load_error() {
            self.set_notice(format!("The settings still could not be read: {err}"), cx);
            return;
        }
        if fresh.spell_language != self.config.spell_language {
            self.spell = None;
        }
        self.config = fresh;
        self.theme_pref = ThemePreference::from_config_str(&self.config.theme);
        self.theme_mode = self.theme_pref.resolve(cx.window_appearance());
        self.sync_field_theme(cx);
        self.zoom_percent = clamp_zoom_percent(self.config.zoom_percent);
        self.sidebar_open = self.config.sidebar_open;
        self.focus_mode = self.config.focus_mode;
        self.load_spell_checker(cx);
        self.set_notice("Settings reloaded", cx);
    }
}

/// A strip across the top of the editor, like the one for files changed on
/// disk.
fn banner(
    kind: StatusKind,
    message: String,
    buttons: Vec<AnyElement>,
    theme: &FilamentTheme,
) -> AnyElement {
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
        .child(fl_status_square(kind, theme))
        .child(
            div()
                .flex_1()
                .min_w(px(160.0))
                .text_size(theme.sz(13.0))
                .text_color(theme.ink)
                .child(message),
        )
        .children(buttons)
        .into_any_element()
}
