//! Export as HTML: a document as a page of its own, from
//! [`crate::document_html`] (what printing lays out), with a stylesheet for
//! reading it in a browser and its local images either embedded or linked.
//!
//! Nothing in the page runs: the Markdown's raw HTML is escaped, links keep
//! only `http`, `https` and `mailto` targets (and relative links to Markdown
//! files, which point at the pages those are exported as), remote images stay
//! links, and a
//! Content-Security-Policy forbids scripts, frames and remote loads besides.

use crate::html::{document_html_with, escape_attr};
use crate::images::relative_link;
use crate::links::{LinkTarget, classify_target};
use base64::Engine;
use std::collections::HashMap;
use std::path::Path;

/// What an export does with images on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportImages {
    /// Put each image in the page as a `data:` URL, so the file stands alone.
    Embed,
    /// Link each image by its path relative to the exported file.
    Link,
}

/// Larger images are linked rather than embedded.
pub const MAX_EMBEDDED_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

/// An exported page, and what the person should know about it (images not
/// found, or too large to embed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedHtml {
    pub html: String,
    pub notes: Vec<String>,
}

/// Added to the page's `<head>`. The policy allows images (embedded, or from
/// the page's own place) and inline styles, and nothing else.
const EXPORT_HEAD: &str = "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src * data: file:; style-src 'unsafe-inline'\">
<style>
:root { color-scheme: light dark; }
body {
  max-width: 46em;
  margin: 2em auto;
  padding: 0 1.25em;
  font-family: system-ui, -apple-system, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif;
  font-size: 16px;
  line-height: 1.55;
  overflow-wrap: break-word;
}
a { color: #1c5fb0; }
@media (prefers-color-scheme: dark) { a { color: #8ab4f8; } }
img { max-width: 100%; height: auto; }
</style>
";

/// `markdown` as a standalone HTML page titled `title`, to be written into
/// `out_dir`. Relative image paths resolve against `doc_dir`, the document's
/// folder (none for an unsaved document). `frontmatter`: a leading `+++` or
/// `---` block is frontmatter, left out of the page.
pub fn export_html(
    markdown: &str,
    title: &str,
    frontmatter: bool,
    doc_dir: Option<&Path>,
    out_dir: &Path,
    images: ExportImages,
    max_embed_bytes: u64,
) -> ExportedHtml {
    let page = document_html_with(markdown, title, frontmatter).replacen(
        "</head>",
        &format!("{EXPORT_HEAD}</head>"),
        1,
    );
    let mut images = ImageExport {
        doc_dir,
        out_dir,
        mode: images,
        max_embed_bytes,
        embedded: HashMap::new(),
        notes: Vec::new(),
    };
    // Every `<img` in the page is one `document_html` wrote: the text's own
    // `<` are escaped.
    const IMG_SRC: &str = "<img src=\"";
    let mut out = String::with_capacity(page.len());
    let mut rest = page.as_str();
    while let Some(at) = rest.find(IMG_SRC) {
        let start = at + IMG_SRC.len();
        let Some(len) = rest[start..].find('"') else {
            break;
        };
        out.push_str(&rest[..start]);
        let src = images.source(&unescape_attr(&rest[start..start + len]));
        escape_attr(&src, &mut out);
        rest = &rest[start + len..];
    }
    out.push_str(rest);
    let mut notes = images.notes;
    let mut seen = std::collections::HashSet::new();
    notes.retain(|note| seen.insert(note.clone()));
    ExportedHtml { html: out, notes }
}

struct ImageExport<'a> {
    doc_dir: Option<&'a Path>,
    out_dir: &'a Path,
    mode: ExportImages,
    max_embed_bytes: u64,
    /// Images already read, by path, so an image shown twice is read once.
    embedded: HashMap<std::path::PathBuf, String>,
    notes: Vec<String>,
}

impl ImageExport<'_> {
    /// What the exported page's `<img src>` is for `src` in the document.
    fn source(&mut self, src: &str) -> String {
        if src
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
        {
            return src.to_string();
        }
        let path = match classify_target(src, self.doc_dir) {
            Some(LinkTarget::Path { path, .. }) => path,
            _ => {
                self.notes.push(format!(
                    "{src} is left as written: save the document first so its images can be found"
                ));
                return src.to_string();
            }
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| src.to_string());
        let linked = relative_link(self.out_dir, &path);
        let size = match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => meta.len(),
            _ => {
                self.notes.push(format!("{name} was not found"));
                return linked;
            }
        };
        if self.mode == ExportImages::Link {
            return linked;
        }
        if size > self.max_embed_bytes {
            self.notes.push(format!(
                "{name} is larger than {}, so it is linked instead of embedded",
                size_label(self.max_embed_bytes)
            ));
            return linked;
        }
        if let Some(uri) = self.embedded.get(&path) {
            return uri.clone();
        }
        match std::fs::read(&path) {
            Ok(bytes) => {
                let uri = format!(
                    "data:{};base64,{}",
                    image_mime(&path, &bytes),
                    base64::engine::general_purpose::STANDARD.encode(&bytes)
                );
                self.embedded.insert(path, uri.clone());
                uri
            }
            Err(err) => {
                self.notes
                    .push(format!("{name} could not be read ({err}), so it is linked"));
                linked
            }
        }
    }
}

/// `10 MB`, `512 KB`, `32 bytes`.
fn size_label(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{} MB", bytes / MB)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} bytes")
    }
}

/// The media type of an image, by its extension, else by its first bytes.
fn image_mime(path: &Path, bytes: &[u8]) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => return "image/png",
        Some("jpg" | "jpeg") => return "image/jpeg",
        Some("gif") => return "image/gif",
        Some("webp") => return "image/webp",
        Some("svg") => return "image/svg+xml",
        Some("bmp") => return "image/bmp",
        Some("avif") => return "image/avif",
        Some("ico") => return "image/x-icon",
        Some("tif" | "tiff") => return "image/tiff",
        _ => {}
    }
    if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

/// Undoes [`escape_attr`].
fn unescape_attr(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "md-core-export-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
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

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake";

    fn img_sources(html: &str) -> Vec<String> {
        html.split("<img src=\"")
            .skip(1)
            .map(|rest| unescape_attr(&rest[..rest.find('"').unwrap()]))
            .collect()
    }

    #[test]
    fn embeds_local_images_and_leaves_remote_ones_as_links() {
        let tmp = TempDir::new("embed");
        tmp.file("notes/img/dot one.png", PNG);
        tmp.file("notes/pic", b"GIF89a...");
        let doc_dir = tmp.0.join("notes");
        let md = "# Notes\n\n![dot](img/dot%20one.png) ![again](<img/dot one.png>)\n\n\
                  ![odd](pic) ![remote](https://example.com/a.png)\n\n![inline](data:image/png;base64,AAAA)\n";
        let out = export_html(
            md,
            "Notes",
            true,
            Some(&doc_dir),
            &tmp.0.join("out"),
            ExportImages::Embed,
            MAX_EMBEDDED_IMAGE_BYTES,
        );
        let srcs = img_sources(&out.html);
        let png = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(PNG)
        );
        assert_eq!(
            srcs,
            [
                png.clone(),
                png,
                "data:image/gif;base64,R0lGODlhLi4u".to_string(),
                "data:image/png;base64,AAAA".to_string(),
            ]
        );
        assert!(
            out.html
                .contains("<a href=\"https://example.com/a.png\">remote</a>")
        );
        assert!(out.notes.is_empty(), "{:?}", out.notes);
        assert!(out.html.contains("Content-Security-Policy"));
        assert!(out.html.contains("<title>Notes</title>"));
    }

    #[test]
    fn links_images_relative_to_the_exported_file() {
        let tmp = TempDir::new("link");
        tmp.file("notes/img/a b.png", PNG);
        let doc_dir = tmp.0.join("notes");
        let out = export_html(
            "![a](img/a%20b.png)",
            "x",
            true,
            Some(&doc_dir),
            &tmp.0.join("site/pages"),
            ExportImages::Link,
            MAX_EMBEDDED_IMAGE_BYTES,
        );
        assert_eq!(img_sources(&out.html), ["../../notes/img/a%20b.png"]);
        assert!(out.notes.is_empty());
    }

    #[test]
    fn large_and_missing_images_are_linked_with_a_note() {
        let tmp = TempDir::new("cap");
        tmp.file("big.png", &[0u8; 64]);
        let out = export_html(
            "![big](big.png) ![gone](gone.png) ![gone](gone.png)",
            "x",
            true,
            Some(&tmp.0),
            &tmp.0,
            ExportImages::Embed,
            32,
        );
        assert_eq!(img_sources(&out.html), ["big.png", "gone.png", "gone.png"]);
        assert_eq!(
            out.notes,
            [
                "big.png is larger than 32 bytes, so it is linked instead of embedded",
                "gone.png was not found",
            ]
        );
    }

    #[test]
    fn an_unsaved_document_keeps_its_relative_images_as_written() {
        let out = export_html(
            "![a](img/a.png)",
            "Untitled",
            true,
            None,
            Path::new("/tmp"),
            ExportImages::Embed,
            MAX_EMBEDDED_IMAGE_BYTES,
        );
        assert_eq!(img_sources(&out.html), ["img/a.png"]);
        assert_eq!(out.notes.len(), 1);
    }

    #[test]
    fn nothing_in_the_page_can_run() {
        let tmp = TempDir::new("safe");
        tmp.file(
            "x.svg",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
        );
        let md = "<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n\
                  [click](javascript:alert(1)) ![svg](x.svg) ![t](\"onerror=\"alert(1).png)\n\n\
                  <iframe src=\"https://example.com\"></iframe>\n";
        let out = export_html(
            md,
            "</title><script>alert(1)</script>",
            true,
            Some(&tmp.0),
            &tmp.0,
            ExportImages::Embed,
            MAX_EMBEDDED_IMAGE_BYTES,
        );
        let html = &out.html;
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<iframe"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        // The only elements with attributes are the ones the page writes.
        for tag in html.split('<').skip(1) {
            let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
            assert!(!tag.contains(" onerror"), "{tag}");
        }
        assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
        // The SVG is an <img>, where scripts never run.
        assert!(html.contains("<img src=\"data:image/svg+xml;base64,"));
        assert_eq!(html.matches("<img").count(), 2);
    }

    #[test]
    fn exported_pages_link_together_and_references_resolve() {
        let tmp = TempDir::new("links");
        let md = "Go [next][n] or <me@example.org>, see [the guide](guide/intro.md#top) \
                  and [bad][b].\n\n[n]: chapter-2.md \"Next page\"\n[b]: javascript:alert(1)\n";
        let out = export_html(
            md,
            "T",
            true,
            Some(&tmp.0),
            &tmp.0,
            ExportImages::Embed,
            MAX_EMBEDDED_IMAGE_BYTES,
        );
        let html = &out.html;
        assert!(
            html.contains("<a href=\"chapter-2.html\" title=\"Next page\">next</a>"),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"guide/intro.html#top\">the guide</a>"),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"mailto:me@example.org\">me@example.org</a>"),
            "{html}"
        );
        assert!(!html.contains("javascript:"), "{html}");
        assert!(!html.contains("]:"), "{html}");
    }
}
