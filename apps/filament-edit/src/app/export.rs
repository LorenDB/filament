//! Export as HTML: the document as a web page of its own, written where a
//! save dialog says. Made by `md_core::export_html` from what printing lays
//! out, with the document's local images embedded (or, from "Export as HTML
//! with linked images…", linked relative to the page).

use super::{EditApp, display_name};
use gpui::Context;
use md_core::files::write_atomic;
use md_core::{ExportImages, MAX_EMBEDDED_IMAGE_BYTES, export_html};
use std::path::{Path, PathBuf};

/// `name.md` → `name.html`.
pub(super) fn html_file_name(document_name: &str) -> String {
    format!("{}.html", title_for(document_name))
}

/// The page's title: the document's name without its extension.
fn title_for(document_name: &str) -> String {
    Path::new(document_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled".to_string())
}

/// The status line after an export to `name`.
fn exported_notice(name: &str, notes: &[String]) -> String {
    match notes {
        [] => format!("Exported {name}"),
        [one] => format!("Exported {name}, but {one}"),
        [first, rest @ ..] => format!("Exported {name}, but {first} (and {} more)", rest.len()),
    }
}

impl EditApp {
    /// Asks where to save the active document as HTML, and writes it there.
    pub(super) fn export_html_dialog(&mut self, images: ExportImages, cx: &mut Context<Self>) {
        let markdown = self.doc.editor.buffer.as_str().to_string();
        let frontmatter = self.doc.in_hugo_site();
        let doc_dir: Option<PathBuf> = self
            .doc
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let name = self.doc.file_name();
        let title = title_for(&name);
        let suggested = html_file_name(&name);
        let start_dir = self.dialog_start_dir();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new()
                        .set_file_name(&suggested)
                        .add_filter("Web page", &["html", "htm"]);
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
                    let out_dir = target.parent().unwrap_or(Path::new("/"));
                    let page = export_html(
                        &markdown,
                        &title,
                        frontmatter,
                        doc_dir.as_deref(),
                        out_dir,
                        images,
                        MAX_EMBEDDED_IMAGE_BYTES,
                    );
                    write_atomic(&target, page.html.as_bytes()).map_err(|e| e.to_string())?;
                    Ok::<Vec<String>, String>(page.notes)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let name = display_name(&path);
                match result {
                    Ok(notes) => this.set_notice(exported_notice(&name, &notes), cx),
                    Err(err) => this.set_notice(format!("Could not export {name}: {err}"), cx),
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_names_replace_the_extension() {
        assert_eq!(html_file_name("notes.md"), "notes.html");
        assert_eq!(html_file_name("Untitled-2.md"), "Untitled-2.html");
        assert_eq!(html_file_name("a.b.markdown"), "a.b.html");
        assert_eq!(html_file_name(""), "Untitled.html");
    }

    #[test]
    fn the_notice_says_what_went_wrong_with_images() {
        assert_eq!(exported_notice("a.html", &[]), "Exported a.html");
        let one = vec!["x.png was not found".to_string()];
        assert_eq!(
            exported_notice("a.html", &one),
            "Exported a.html, but x.png was not found"
        );
        let two = vec![
            "x.png was not found".to_string(),
            "y.png was not found".to_string(),
        ];
        assert_eq!(
            exported_notice("a.html", &two),
            "Exported a.html, but x.png was not found (and 1 more)"
        );
    }
}
