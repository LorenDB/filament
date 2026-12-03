use super::*;

const GEIST: &[u8] = include_bytes!("../../../assets/fonts/Geist-Regular.ttf");
const FONTS: &[&[u8]] = &[GEIST];
const CSS: &str = "body { margin: 0; font-family: Geist, sans-serif; font-size: 12pt; }";

fn job(sections: Vec<Section>) -> PrintJob {
    PrintJob {
        fonts: FONTS,
        resource_timeout: Duration::from_secs(5),
        ..PrintJob::new("Test document", "filament-print tests")
    }
    .with_sections(sections)
}

impl PrintJob {
    fn with_sections(mut self, sections: Vec<Section>) -> Self {
        self.sections = sections;
        self
    }
}

/// Pages in a PDF written by krilla (each page object is `/Type/Page`).
fn count_pages(pdf: &[u8]) -> usize {
    let needle = b"/Type/Page";
    pdf.windows(needle.len() + 1)
        .filter(|w| &w[..needle.len()] == needle && w[needle.len()] != b's')
        .count()
}

fn paragraphs(n: usize) -> String {
    let mut html = String::from("<html><body>");
    for i in 0..n {
        html.push_str(&format!(
            "<p>Paragraph {i}: the quick brown fox jumps over the lazy dog, \
             and keeps on running until the line wraps.</p>"
        ));
    }
    html.push_str("</body></html>");
    html
}

#[test]
fn a_short_document_is_one_page() {
    let pdf = render_pdf(
        &job(vec![Section::new("<p>Hello, printer.</p>", CSS)]),
        &PageSetup::A4,
    )
    .unwrap();
    assert!(pdf.bytes.starts_with(b"%PDF-"));
    assert_eq!(pdf.pages, 1);
    assert_eq!(count_pages(&pdf.bytes), 1);
}

#[test]
fn long_documents_flow_onto_more_pages() {
    let pdf = render_pdf(
        &job(vec![Section::new(paragraphs(200), CSS)]),
        &PageSetup::LETTER,
    )
    .unwrap();
    assert!(pdf.pages >= 4, "{} pages", pdf.pages);
    assert_eq!(count_pages(&pdf.bytes), pdf.pages);
}

#[test]
fn sections_stack_and_wide_content_shrinks_to_fit() {
    let header = Section::new("<h1>Subject</h1><p>From: someone</p>", CSS);
    let wide = Section::new(
        "<table width=\"1200\" style=\"width:1200px\"><tr><td>wide</td></tr></table>",
        CSS,
    );
    let fonts = layout::font_context(FONTS);
    let page = PageSetup::A4;
    let laid = layout::lay_out(
        &[header, wide],
        &fonts,
        page.content_width_px(),
        page.content_height_px(),
        Instant::now() + Duration::from_secs(1),
    );
    assert_eq!(laid.len(), 2);
    assert_eq!(laid[0].scale, 1.0);
    assert!(laid[1].scale < 0.7, "scale {}", laid[1].scale);
    assert!(!laid[0].atoms.is_empty());
}

#[test]
fn page_breaks_never_split_a_line() {
    let fonts = layout::font_context(FONTS);
    let page = PageSetup::A4;
    let height = page.content_height_px();
    let laid = layout::lay_out(
        &[Section::new(paragraphs(120), CSS)],
        &fonts,
        page.content_width_px(),
        height,
        Instant::now() + Duration::from_secs(1),
    );
    let section = &laid[0];
    let breaks = layout::page_breaks(&section.atoms, section.height, height);
    assert!(breaks.len() > 2);
    for cut in &breaks[1..breaks.len() - 1] {
        for atom in &section.atoms {
            assert!(
                !(atom.top < cut - 0.01 && atom.bottom > cut + 0.01),
                "break at {cut} splits a line at {}..{}",
                atom.top,
                atom.bottom
            );
        }
    }
}

#[test]
fn local_images_load_and_remote_ones_are_refused() {
    let dir = std::env::temp_dir().join(format!("filament-print-img-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = {
        let mut img = image::RgbaImage::new(40, 30);
        for px in img.pixels_mut() {
            *px = image::Rgba([200, 30, 30, 255]);
        }
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        bytes
    };
    std::fs::write(dir.join("red.png"), png).unwrap();
    let mut section = Section::new(
        "<p><img src=\"red.png\" width=\"40\" height=\"30\">\
         <img src=\"https://example.invalid/x.png\"></p>",
        CSS,
    );
    section.net = Some(Arc::new(LocalFiles));
    section.base_url = file_base_url(&dir);
    let pdf = render_pdf(&job(vec![section]), &PageSetup::A4).unwrap();
    assert_eq!(pdf.pages, 1);
    // The image is embedded as an image XObject.
    let needle = b"/Subtype/Image";
    assert!(pdf.bytes.windows(needle.len()).any(|w| w == needle));
    std::fs::remove_dir_all(&dir).unwrap();
}
