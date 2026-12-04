//! Pasting and dropping images into a document.
//!
//! An image pasted from the clipboard (a screenshot, an image copied in a
//! browser) is saved in the document's images folder — `images/` beside it
//! unless the settings' `pasted_images_folder` names another — as
//! `pasted-2026-12-03-141530.png`. An image file dropped on the window is
//! linked where it is when it is in the document's folder or the workspace
//! folder holding it, and otherwise copied into the images folder, which the
//! status line says. Either way `![](path)` goes in at the caret (or where the
//! file was dropped) at once, as one undo step, with the caret inside the
//! `![]` for its alt text; the file is written off the UI thread, under a
//! name chosen (and held) up front.
//!
//! An untitled document has no folder yet, so Save As opens first, and the
//! image goes in once the document is saved there.

use super::{ActiveInput, AfterSave, EditApp};
use crate::document::DocId;
use gpui::{App, ClipboardEntry, Context, Image, ImageFormat, Keystroke, Window};
use md_core::files::write_atomic;
use md_core::images::{
    image_markdown_edit, images_dir, is_image_path, is_within, pasted_image_name, relative_link,
    unique_file_name,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Images waiting to go into a document.
pub(super) enum NewImages {
    /// From the clipboard.
    Pasted(Image),
    /// Image files dropped on the window.
    Dropped(Vec<PathBuf>),
}

/// Pasting and dropping state kept on the app.
#[derive(Default)]
pub(super) struct ImageState {
    /// Images waiting for an untitled document to be saved somewhere.
    pending: Option<(DocId, NewImages)>,
    /// Files being written, whose names are taken already.
    writing: HashSet<PathBuf>,
}

/// The image on the clipboard, when it holds an image and no text. Text wins
/// when there is both (a web page copied with its pictures).
fn clipboard_image(cx: &App) -> Option<Image> {
    let item = cx.read_from_clipboard()?;
    if item.text().is_some_and(|t| !t.is_empty()) {
        return None;
    }
    item.into_entries().find_map(|entry| match entry {
        ClipboardEntry::Image(image) => Some(image),
        _ => None,
    })
}

fn extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
    }
}

/// Where the images go, worked out from the document and the settings.
struct Places {
    doc_dir: PathBuf,
    images_dir: PathBuf,
    /// The folders whose files are linked where they are: the document's,
    /// and any workspace folder holding it.
    tree: Vec<PathBuf>,
    /// Now, for a pasted image's name: `2026-12-03-141530`.
    stamp: String,
}

/// A file to write for an image.
#[derive(Debug, PartialEq, Eq)]
enum Write {
    /// A pasted image's bytes.
    New { path: PathBuf, bytes: Vec<u8> },
    /// A dropped file from outside the document's folders.
    Copy { from: PathBuf, to: PathBuf },
}

impl Write {
    fn path(&self) -> &Path {
        match self {
            Write::New { path, .. } | Write::Copy { to: path, .. } => path,
        }
    }
}

/// What to put in the document, and what to write for it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    /// A link for each image, relative to the document.
    links: Vec<String>,
    writes: Vec<Write>,
}

/// Whether two files hold the same bytes (read only when their sizes
/// match).
fn same_contents(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    match (size(a), size(b)) {
        (Some(x), Some(y)) if x == y => {
            matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y)
        }
        _ => false,
    }
}

/// Chooses a file and a link for each image. Names in `reserved` (files
/// still being written) count as taken.
fn plan_images(images: NewImages, places: &Places, reserved: &HashSet<PathBuf>) -> Plan {
    let mut plan = Plan::default();
    let dir = &places.images_dir;
    let taken = |plan: &Plan, name: &str| {
        let path = dir.join(name);
        path.exists() || reserved.contains(&path) || plan.writes.iter().any(|w| w.path() == path)
    };
    match images {
        NewImages::Pasted(image) => {
            let name =
                pasted_image_name(&places.stamp, extension(image.format), |n| taken(&plan, n));
            let path = dir.join(name);
            plan.links.push(relative_link(&places.doc_dir, &path));
            plan.writes.push(Write::New {
                path,
                bytes: image.bytes,
            });
        }
        NewImages::Dropped(paths) => {
            for from in paths {
                if places.tree.iter().any(|root| is_within(&from, root)) {
                    plan.links.push(relative_link(&places.doc_dir, &from));
                    continue;
                }
                let name = from
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "image".to_string());
                // The same file dropped again is linked, not copied twice.
                let existing = dir.join(&name);
                if same_contents(&from, &existing) {
                    plan.links.push(relative_link(&places.doc_dir, &existing));
                    continue;
                }
                let to = dir.join(unique_file_name(&name, |n| taken(&plan, n)));
                plan.links.push(relative_link(&places.doc_dir, &to));
                plan.writes.push(Write::Copy { from, to });
            }
        }
    }
    plan
}

/// Writes the files. Runs off the UI thread. Returns what went wrong.
fn write_images(writes: Vec<Write>) -> Vec<String> {
    let mut errors = Vec::new();
    for write in writes {
        let result = match &write {
            Write::New { path, bytes } => path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| write_atomic(path, bytes)),
            Write::Copy { from, to } => std::fs::read(from).and_then(|bytes| {
                to.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| write_atomic(to, &bytes))
            }),
        };
        if let Err(err) = result {
            errors.push(match &write {
                Write::New { .. } => format!("Could not save the pasted image: {err}"),
                Write::Copy { from, .. } => {
                    format!("Could not copy {}: {err}", file_name(from))
                }
            });
        }
    }
    errors
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The status line once `writes` are done; `folder` is the images folder
/// as the settings name it.
fn written_notice(writes: &[Write], folder: &str) -> Option<String> {
    let names = match writes {
        [] => return None,
        [one] => file_name(one.path()),
        many => format!("{} images", many.len()),
    };
    let folder = match folder.trim_end_matches('/') {
        "" => "the document's folder".to_string(),
        folder => format!("{folder}/"),
    };
    Some(if writes.iter().any(|w| matches!(w, Write::Copy { .. })) {
        format!("Copied {names} into {folder}")
    } else {
        format!("Saved {names} in {folder}")
    })
}

impl EditApp {
    /// Ctrl+V or Shift+Insert in the editor with an image on the clipboard:
    /// puts it in the document. Returns whether the key was taken.
    pub(super) fn try_paste_image(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        let m = &ks.modifiers;
        let paste_key = ((m.control || m.platform) && !m.alt && ks.key == "v")
            || (m.shift && !m.control && !m.platform && ks.key == "insert");
        paste_key && self.paste_image_from_clipboard(cx)
    }

    /// Puts the clipboard's image in the document at the caret. Returns
    /// whether there was one, so the caller pastes text otherwise.
    pub(super) fn paste_image_from_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(image) = clipboard_image(cx) else {
            return false;
        };
        self.insert_images(self.doc.id, NewImages::Pasted(image), None, cx);
        true
    }

    /// Files dropped on the window: images go into the document where they
    /// were dropped (at the caret, when that was not over the text), folders
    /// into the sidebar, and other files open.
    pub(super) fn drop_paths(
        &mut self,
        paths: &[PathBuf],
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (images, others): (Vec<PathBuf>, Vec<PathBuf>) = paths
            .iter()
            .cloned()
            .partition(|p| p.is_file() && is_image_path(p));
        if !images.is_empty() {
            let pos = window.mouse_position();
            let editor = &self.doc.editor;
            let at = editor
                .scroll
                .bounds()
                .contains(&pos)
                .then(|| editor.byte_index_for_point(pos));
            self.insert_images(self.doc.id, NewImages::Dropped(images), at, cx);
        }
        for path in others {
            if path.is_dir() {
                self.add_root(path, cx);
            } else {
                self.open_path(path, cx);
            }
        }
        cx.notify();
    }

    /// Puts `images` into document `doc` at byte `at` of its text (its caret
    /// or selection when `None`), and writes their files off the UI thread.
    /// An unsaved document is saved first.
    fn insert_images(
        &mut self,
        doc: DocId,
        images: NewImages,
        at: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc_path) = self.doc_ref(doc).and_then(|d| d.path.clone()) else {
            self.images.pending = Some((doc, images));
            self.activate_doc(doc, cx);
            self.set_notice(
                "Save the document first: its images go in a folder beside it",
                cx,
            );
            self.save_as_dialog(AfterSave::InsertImages, cx);
            return;
        };
        let Some(doc_dir) = doc_path.parent().map(Path::to_path_buf) else {
            return;
        };
        let folder = self.config.pasted_images_folder.trim().to_string();
        let mut tree = vec![doc_dir.clone()];
        tree.extend(
            self.roots
                .iter()
                .filter(|root| doc_path.starts_with(&root.path))
                .map(|root| root.path.clone()),
        );
        let places = Places {
            images_dir: images_dir(&doc_dir, &folder),
            doc_dir,
            tree,
            stamp: chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string(),
        };
        let Plan { links, writes } = plan_images(images, &places, &self.images.writing);
        self.insert_links(doc, at, &links, cx);
        if writes.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = writes.iter().map(|w| w.path().to_path_buf()).collect();
        self.images.writing.extend(paths.iter().cloned());
        let written = written_notice(&writes, &folder);
        let writing = cx
            .background_executor()
            .spawn(async move { write_images(writes) });
        cx.spawn(async move |this, cx| {
            let errors = writing.await;
            let _ = this.update(cx, |this, cx| {
                for path in &paths {
                    this.images.writing.remove(path);
                }
                if let Some(notice) = errors.into_iter().next().or(written) {
                    this.set_notice(notice, cx);
                }
            });
        })
        .detach();
    }

    /// Inserts links to images into document `doc`.
    fn insert_links(
        &mut self,
        doc: DocId,
        at: Option<usize>,
        links: &[String],
        cx: &mut Context<Self>,
    ) {
        if links.is_empty() {
            return;
        }
        let active = doc == self.doc.id;
        let Some(document) = self.doc_mut(doc) else {
            return;
        };
        let editor = &mut document.editor;
        let text = editor.buffer.as_str();
        let range = match at.filter(|&at| at <= text.len() && text.is_char_boundary(at)) {
            Some(at) => at..at,
            None => {
                let caret = editor.buffer.cursor();
                editor.buffer.selection().unwrap_or(caret..caret)
            }
        };
        editor.apply_edit(image_markdown_edit(range, links));
        if active {
            self.active_input = ActiveInput::Editor;
            self.after_editor_edit(cx);
        } else {
            editor.reanalyze();
            cx.notify();
        }
    }

    /// After Save As for images waiting on an untitled document.
    pub(super) fn insert_pending_images(&mut self, cx: &mut Context<Self>) {
        let Some((doc, images)) = self.images.pending.take() else {
            return;
        };
        if self.doc_ref(doc).is_some_and(|d| d.path.is_some()) {
            self.insert_images(doc, images, None, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("filament-edit-images-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, rel: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn places(tmp: &TempDir) -> Places {
        let doc_dir = tmp.0.join("notes/sub");
        Places {
            images_dir: images_dir(&doc_dir, "images"),
            tree: vec![doc_dir.clone(), tmp.0.join("notes")],
            doc_dir,
            stamp: "2026-12-03-141530".into(),
        }
    }

    fn pasted() -> NewImages {
        NewImages::Pasted(Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]))
    }

    #[test]
    fn pasted_images_are_saved_beside_the_document() {
        let tmp = TempDir::new("paste");
        let places = places(&tmp);
        let plan = plan_images(pasted(), &places, &HashSet::new());
        assert_eq!(plan.links, ["images/pasted-2026-12-03-141530.png"]);
        let first = plan.writes[0].path().to_path_buf();
        // While the first is still being written, a second paste in the
        // same second gets a name of its own.
        let reserved = HashSet::from([first.clone()]);
        let second = plan_images(pasted(), &places, &reserved);
        assert_eq!(second.links, ["images/pasted-2026-12-03-141530-2.png"]);

        assert_eq!(
            written_notice(&plan.writes, "images").as_deref(),
            Some("Saved pasted-2026-12-03-141530.png in images/")
        );
        assert!(write_images(plan.writes).is_empty());
        assert_eq!(std::fs::read(&first).unwrap(), [1, 2, 3]);
        // Written: the name is taken on disk now.
        let third = plan_images(pasted(), &places, &HashSet::new());
        assert_eq!(third.links, ["images/pasted-2026-12-03-141530-2.png"]);
        // Nothing but the image: no temporary files left.
        assert_eq!(std::fs::read_dir(&places.images_dir).unwrap().count(), 1);
    }

    #[test]
    fn dropped_images_in_the_folder_tree_are_linked_where_they_are() {
        let tmp = TempDir::new("drop-in");
        let places = places(&tmp);
        let beside = tmp.file("notes/sub/shots/a b.png", b"a");
        let elsewhere_in_tree = tmp.file("notes/assets/logo.svg", b"<svg/>");
        let plan = plan_images(
            NewImages::Dropped(vec![beside, elsewhere_in_tree]),
            &places,
            &HashSet::new(),
        );
        assert_eq!(plan.links, ["shots/a%20b.png", "../assets/logo.svg"]);
        assert!(plan.writes.is_empty(), "nothing is copied");
        assert_eq!(written_notice(&plan.writes, "images"), None);
    }

    #[test]
    fn dropped_images_from_elsewhere_are_copied_into_the_images_folder() {
        let tmp = TempDir::new("drop-out");
        let places = places(&tmp);
        let outside = tmp.file("Downloads/photo.jpg", b"one");
        let other = tmp.file("Pictures/photo.jpg", b"two");
        let plan = plan_images(
            NewImages::Dropped(vec![outside.clone()]),
            &places,
            &HashSet::new(),
        );
        assert_eq!(plan.links, ["images/photo.jpg"]);
        assert_eq!(
            written_notice(&plan.writes, "images/").as_deref(),
            Some("Copied photo.jpg into images/")
        );
        assert!(write_images(plan.writes).is_empty());
        // Dropped again: the copy is reused. Another file of the same name
        // gets a name of its own, also within one drop.
        let third = tmp.file("Desktop/photo.jpg", b"three");
        let again = plan_images(
            NewImages::Dropped(vec![outside, other, third]),
            &places,
            &HashSet::new(),
        );
        assert_eq!(
            again.links,
            [
                "images/photo.jpg",
                "images/photo-2.jpg",
                "images/photo-3.jpg"
            ]
        );
        assert_eq!(
            written_notice(&again.writes, "images").as_deref(),
            Some("Copied 2 images into images/")
        );
        assert!(write_images(again.writes).is_empty());
        assert_eq!(
            std::fs::read(places.images_dir.join("photo-2.jpg")).unwrap(),
            b"two"
        );
    }

    #[test]
    fn an_empty_setting_keeps_images_beside_the_document() {
        let tmp = TempDir::new("flat");
        let mut places = places(&tmp);
        places.images_dir = places.doc_dir.clone();
        let plan = plan_images(pasted(), &places, &HashSet::new());
        assert_eq!(plan.links, ["pasted-2026-12-03-141530.png"]);
        assert_eq!(
            written_notice(&plan.writes, "").as_deref(),
            Some("Saved pasted-2026-12-03-141530.png in the document's folder")
        );
    }

    #[test]
    fn failures_are_reported() {
        let tmp = TempDir::new("fail");
        let mut places = places(&tmp);
        // A file where the folder should be.
        let blocker = tmp.file("blocker", b"x");
        places.images_dir = blocker.join("images");
        let plan = plan_images(pasted(), &places, &HashSet::new());
        let errors = write_images(plan.writes);
        assert!(errors[0].starts_with("Could not save the pasted image"));
        let gone = write_images(vec![Write::Copy {
            from: tmp.0.join("gone.png"),
            to: tmp.0.join("out/gone.png"),
        }]);
        assert!(gone[0].starts_with("Could not copy gone.png"), "{gone:?}");
    }
}
