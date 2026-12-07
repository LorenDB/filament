//! Printing a document and exporting it as PDF.
//!
//! The document is rendered from the same Markdown analysis the editor
//! styles (`md_core::document_html`), without its frontmatter and with its
//! local images, in the editor's fonts, and laid out on paper by
//! `filament_print`.

use filament_print::{LocalFiles, PageSetup, PrintJob, Section, file_base_url};
use std::path::Path;
use std::sync::Arc;

/// Margins around the printed text.
pub const MARGIN_MM: f32 = 20.0;

/// Print styles: the editor's fonts at a reading size, dark text on paper.
/// `!important` lets the code fonts override the inline styles the HTML
/// shares with email.
const PRINT_CSS: &str = r#"
html { background: white; color: #1b1b1b; }
body {
    margin: 0;
    font-family: "Geist", sans-serif;
    font-size: 11pt;
    line-height: 1.5;
    overflow-wrap: break-word;
}
body > :first-child { margin-top: 0 !important; }
code, pre { font-family: "Geist Mono", monospace !important; }
a { color: #1c5fb0; }
img { max-width: 100%; height: auto; }
"#;

/// The print job for a document's text. `path` is where the document is
/// saved, if it is, which relative image paths resolve against. `frontmatter`
/// says whether a leading `+++` or `---` block is frontmatter (left out).
pub fn job(title: &str, markdown: &str, path: Option<&Path>, frontmatter: bool) -> PrintJob {
    let mut section = Section::new(
        md_core::document_html_with(markdown, title, frontmatter),
        PRINT_CSS,
    );
    section.net = Some(Arc::new(LocalFiles));
    section.base_url = path.and_then(Path::parent).and_then(file_base_url);
    let mut job = PrintJob::new(title, "Filament Edit");
    job.fonts = filament_ui::BUNDLED_FONTS;
    job.sections.push(section);
    job
}

/// Paper for Export as PDF: the locale's, with the print margins.
pub fn export_page() -> PageSetup {
    PageSetup::for_locale().with_margins(MARGIN_MM)
}

/// `name.md` → `name.pdf`.
pub fn pdf_file_name(document_name: &str) -> String {
    let stem = Path::new(document_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled".to_string());
    format!("{stem}.pdf")
}

/// "1 page" / "3 pages".
pub fn pages(n: usize) -> String {
    if n == 1 {
        "1 page".to_string()
    } else {
        format!("{n} pages")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_names_replace_the_extension() {
        assert_eq!(pdf_file_name("notes.md"), "notes.pdf");
        assert_eq!(pdf_file_name("Untitled-2.md"), "Untitled-2.pdf");
        assert_eq!(pdf_file_name("archive.tar.md"), "archive.tar.pdf");
        assert_eq!(pdf_file_name(""), "Untitled.pdf");
    }

    #[test]
    fn documents_render_with_their_local_images() {
        let dir = std::env::temp_dir().join(format!("filament-edit-print-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("img")).unwrap();
        let mut png = Vec::new();
        image_bytes(&mut png);
        std::fs::write(dir.join("img/dot.png"), &png).unwrap();
        let doc = dir.join("notes.md");
        let markdown =
            "---\ntitle: Notes\n---\n# Notes\n\nSome **bold** text.\n\n![dot](img/dot.png)\n";
        let job = job("notes.md", markdown, Some(&doc), true);
        let dir_url = if cfg!(windows) {
            format!("file:///{}/", dir.display().to_string().replace('\\', "/"))
        } else {
            format!("file://{}/", dir.display())
        };
        assert_eq!(job.sections[0].base_url.as_deref(), Some(dir_url.as_str()));
        let pdf = filament_print::render_pdf(&job, &export_page()).unwrap();
        assert_eq!(pdf.pages, 1);
        let needle = b"/Subtype/Image";
        assert!(pdf.bytes.windows(needle.len()).any(|w| w == needle));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A tiny PNG, written by hand so the test needs no image encoder.
    fn image_bytes(out: &mut Vec<u8>) {
        // 1×1 red pixel.
        out.extend_from_slice(&[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ]);
    }
}
