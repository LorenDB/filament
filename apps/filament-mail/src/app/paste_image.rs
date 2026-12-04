//! Pasting an image (a screenshot, an image copied in a browser) into the
//! message or the reply box attaches it as a file.
//!
//! The image is written to `pasted-images/` beside the mail cache, so a draft
//! that holds it still finds it after a restart, and then joins the
//! attachments like any file picked or dropped. It is not placed inside the
//! text: the Markdown that becomes the HTML body has no inline images.

use super::*;
use gpui::{App, ClipboardEntry, Image, ImageFormat, Keystroke};
use mail_core::compose_checks::pasted_image_file_name_now;

/// Pasted images older than this are removed when the next one is pasted, unless
/// an unsent message still holds them.
const KEEP_PASTED_IMAGES: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The image on the clipboard, when it holds an image and no text. Text wins
/// when there is both (a web page copied with its pictures).
pub(super) fn clipboard_image(cx: &App) -> Option<Image> {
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

/// Removes the files in `dir` that were last written more than `max_age` ago and
/// are not in `keep`. Returns how many it removed.
fn purge_old_pasted_images(dir: &Path, keep: &HashSet<PathBuf>, max_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if old && !keep.contains(&path) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Writes `image` into `dir` under a fresh name and returns the path. Old
/// pasted images in `dir` that nothing in `keep` refers to are removed first;
/// with `keep` unknown (`None`) nothing is removed.
fn save_pasted_image(
    dir: &Path,
    image: &Image,
    keep: Option<&HashSet<PathBuf>>,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    if let Some(keep) = keep {
        purge_old_pasted_images(dir, keep, KEEP_PASTED_IMAGES);
    }
    let name = pasted_image_file_name_now(extension(image.format), |n| dir.join(n).exists());
    let path = dir.join(&name);
    let partial = dir.join(format!(".{name}.part"));
    std::fs::write(&partial, &image.bytes)?;
    std::fs::rename(&partial, &path)?;
    Ok(path)
}

impl UndoAction {
    /// The attachment files this action would put back in a composer.
    fn attachment_paths(&self, out: &mut HashSet<PathBuf>) {
        match self {
            Self::ReopenCompose(snapshot) => out.extend(snapshot.attachments.iter().cloned()),
            Self::Many(all) => all.iter().for_each(|a| a.attachment_paths(out)),
            _ => {}
        }
    }
}

impl SendOrigin {
    fn attachment_paths(&self, out: &mut HashSet<PathBuf>) {
        match self {
            Self::Compose(snapshot) => out.extend(snapshot.attachments.iter().cloned()),
            Self::QuickReply { attachments, .. } => out.extend(attachments.iter().cloned()),
        }
    }
}

impl MailApp {
    /// Attachment files that unsent work in memory still refers to: the open
    /// composer and reply box, replies put aside, sends held for undo, and the
    /// Undo of a message put away. (Reply drafts in the cache are added from there.)
    fn attachments_in_use(&self) -> HashSet<PathBuf> {
        let mut paths: HashSet<PathBuf> = HashSet::new();
        paths.extend(self.compose_attachments.iter().cloned());
        paths.extend(self.quick_reply_attachments.iter().cloned());
        for stash in self.quick_reply_stashes.values() {
            paths.extend(stash.attachments.iter().cloned());
        }
        for held in &self.pending_sends {
            paths.extend(held.draft.attachments.iter().cloned());
            held.origin.attachment_paths(&mut paths);
        }
        for undo in self.toasts.iter().filter_map(|t| t.undo.as_ref()) {
            undo.attachment_paths(&mut paths);
        }
        paths
    }

    /// Ctrl+V or Shift+Insert in the message or the reply box with an image on
    /// the clipboard: attaches it. Returns whether the key was taken.
    pub(super) fn try_paste_image(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        let m = &ks.modifiers;
        let paste_key = ((m.control || m.platform) && ks.key == "v")
            || (m.shift && !m.control && !m.platform && ks.key == "insert");
        paste_key && self.paste_image_from_clipboard(cx)
    }

    /// Attaches the clipboard's image to the message or reply box that has
    /// focus. Returns whether there was one to attach, so the caller pastes
    /// text otherwise.
    pub(super) fn paste_image_from_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let to_compose = match self.active_input {
            ActiveInput::ComposeBody if self.compose_open => true,
            ActiveInput::QuickReply if self.selected_thread_id.is_some() => false,
            _ => return false,
        };
        let Some(image) = clipboard_image(cx) else {
            return false;
        };
        let dir = MailDb::db_path().with_file_name("pasted-images");
        let mut in_use = self.attachments_in_use();
        let saving = run_blocking("paste-image", move || {
            // Unsent quick replies in the cache keep attachment paths too. If they
            // cannot be read, nothing is purged. Read-only: this never migrates the
            // cache, which only startup does (`cache_open`).
            let keep = MailDb::open_read_only(&MailDb::db_path())
                .and_then(|db| db.load_reply_drafts())
                .ok()
                .map(|drafts| {
                    in_use.extend(drafts.into_iter().flat_map(|d| d.attachments).map(PathBuf::from));
                    in_use
                });
            save_pasted_image(&dir, &image, keep.as_ref())
        });
        cx.spawn(async move |this, cx| {
            let saved = saving.await.and_then(|r| r.map_err(|e| e.to_string()));
            let _ = this.update(cx, |app, cx| match saved {
                Ok(path) if to_compose => app.attach_paths_to_compose(vec![path], cx),
                Ok(path) => app.attach_paths_to_quick_reply(vec![path], true, cx),
                Err(err) => {
                    let scope = if to_compose {
                        ErrorScope::Compose
                    } else {
                        ErrorScope::Reader
                    };
                    app.set_error_in(scope, format!("Could not attach the pasted image: {err}"));
                    cx.notify();
                }
            });
        })
        .detach();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_each_pasted_image_under_its_own_name() {
        let dir = std::env::temp_dir().join(format!("filament-paste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let image = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]);
        let first = save_pasted_image(&dir, &image, Some(&HashSet::new())).unwrap();
        let second = save_pasted_image(&dir, &image, Some(&HashSet::new())).unwrap();
        assert_ne!(first, second);
        for path in [&first, &second] {
            let name = path.file_name().unwrap().to_string_lossy();
            assert!(name.starts_with("pasted-image-") && name.ends_with(".png"), "{name}");
            assert_eq!(std::fs::read(path).unwrap(), [1, 2, 3]);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no temp files left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_pasted_images_are_removed_unless_something_still_uses_them() {
        let dir = std::env::temp_dir().join(format!("filament-purge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old_at = std::time::SystemTime::now() - 2 * KEEP_PASTED_IMAGES;
        let make = |name: &str, old: bool| {
            let path = dir.join(name);
            std::fs::write(&path, b"x").unwrap();
            if old {
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(old_at)
                    .unwrap();
            }
            path
        };
        let used = make("used-old.png", true);
        let unused = make("unused-old.png", true);
        let fresh = make("fresh.png", false);
        let keep = HashSet::from([used.clone()]);
        assert_eq!(purge_old_pasted_images(&dir, &keep, KEEP_PASTED_IMAGES), 1);
        assert!(used.exists(), "a referenced file survives");
        assert!(!unused.exists(), "an unreferenced old file goes");
        assert!(fresh.exists(), "a recent file stays");

        // Saving with the references unknown removes nothing.
        let image = Image::from_bytes(ImageFormat::Png, vec![1]);
        let other = make("other-old.png", true);
        save_pasted_image(&dir, &image, None).unwrap();
        assert!(other.exists());
        save_pasted_image(&dir, &image, Some(&HashSet::new())).unwrap();
        assert!(!other.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
