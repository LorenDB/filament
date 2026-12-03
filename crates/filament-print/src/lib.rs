//! Printing for the Filament apps.
//!
//! A [`PrintJob`] is one or more HTML [`Section`]s, stacked top to bottom.
//! [`render_pdf`] lays them out with Blitz at the width of the page's printed
//! area, breaks pages between lines of text (never through one, when it can
//! help it), and paints each page through Blitz into a vector PDF with
//! krilla: text stays text in embedded fonts. [`portal`] shows the desktop's
//! print dialog and sends the PDF to the printer.
//!
//! Everything here blocks; call it off the UI thread. Blitz documents are
//! created, used and dropped on the calling thread.

mod layout;
mod net;
mod paper;
mod pdf;
#[cfg(target_os = "linux")]
pub mod portal;

pub use blitz_traits::net::NetProvider;
pub use net::{LocalFiles, file_base_url};
pub use paper::{DEFAULT_MARGIN_MM, PageSetup};

use anyhow::{Context as _, Result};
use krilla::Document;
use krilla::geom::{PathBuilder, Point, Rect as PdfRect, Transform};
use krilla::metadata::Metadata;
use krilla::page::PageSettings;
use krilla::paint::{Fill, FillRule};
use krilla::text::{Font, TextDirection};
use paper::{PT_PER_MM, PT_PER_PX};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One HTML document of a print job.
#[derive(Clone)]
pub struct Section {
    pub html: String,
    /// A user-agent stylesheet added after Blitz's default one: the
    /// document's own styles still win over it.
    pub css: String,
    /// Loads the document's images and stylesheets; without one nothing is
    /// loaded.
    pub net: Option<Arc<dyn NetProvider>>,
    /// What relative URLs resolve against, e.g. [`file_base_url`].
    pub base_url: Option<String>,
}

impl Section {
    pub fn new(html: impl Into<String>, css: impl Into<String>) -> Self {
        Self {
            html: html.into(),
            css: css.into(),
            net: None,
            base_url: None,
        }
    }
}

/// What to print.
#[derive(Clone)]
pub struct PrintJob {
    /// The PDF's title (and the print job's name).
    pub title: String,
    /// The application, recorded as the PDF's creator.
    pub creator: String,
    pub sections: Vec<Section>,
    /// Fonts to offer the documents besides the system's, e.g. the app's
    /// bundled ones. The first one also sets the page numbers.
    pub fonts: &'static [&'static [u8]],
    /// How long to wait for images and stylesheets before printing without
    /// the ones still loading.
    pub resource_timeout: Duration,
    /// Number the pages ("2 / 5") in the bottom margin, when there are
    /// several and the margin has room.
    pub page_numbers: bool,
}

impl PrintJob {
    pub fn new(title: impl Into<String>, creator: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            creator: creator.into(),
            sections: Vec::new(),
            fonts: &[],
            resource_timeout: Duration::from_secs(10),
            page_numbers: true,
        }
    }
}

/// A finished PDF.
pub struct Pdf {
    pub bytes: Vec<u8>,
    pub pages: usize,
}

/// Lays out and paints `job` onto pages of `page`.
pub fn render_pdf(job: &PrintJob, page: &PageSetup) -> Result<Pdf> {
    let page = page.sanitized();
    let width = page.content_width_px();
    let height = page.content_height_px();
    let fonts = layout::font_context(job.fonts);
    let deadline = Instant::now() + job.resource_timeout;
    let mut sections = layout::lay_out(&job.sections, &fonts, width, height, deadline);

    // Stack the sections and break the whole into pages.
    let mut offsets = Vec::with_capacity(sections.len());
    let mut atoms = Vec::new();
    let mut total = 0.0f32;
    for section in &sections {
        offsets.push(total);
        atoms.extend(section.atoms.iter().map(|a| layout::Atom {
            top: a.top + total,
            bottom: a.bottom + total,
            ..*a
        }));
        total += section.height;
    }
    atoms.sort_by(|a, b| a.top.total_cmp(&b.top));
    let breaks = layout::page_breaks(&atoms, total, height);
    let page_count = breaks.len() - 1;

    let mut document = Document::new();
    let mut metadata = Metadata::new().creator(job.creator.clone());
    if !job.title.trim().is_empty() {
        metadata = metadata.title(job.title.clone());
    }
    document.set_metadata(metadata);

    let numbers = (job.page_numbers && page_count > 1)
        .then(|| job.fonts.first())
        .flatten()
        .and_then(|bytes| Footer::new(bytes, &page));

    let mut resources = pdf::Resources::default();
    let page_w_pt = page.width_mm * PT_PER_MM;
    let page_h_pt = page.height_mm * PT_PER_MM;
    for (index, slice) in breaks.windows(2).enumerate() {
        let (top, bottom) = (slice[0], slice[1]);
        let settings = PageSettings::from_wh(page_w_pt, page_h_pt).context("invalid paper size")?;
        let mut pdf_page = document.start_page_with(settings);
        let mut surface = pdf_page.surface();
        // CSS pixels from the top left of the printed area.
        surface.push_transform(&Transform::from_row(
            PT_PER_PX,
            0.0,
            0.0,
            PT_PER_PX,
            page.margin_left_mm * PT_PER_MM,
            page.margin_top_mm * PT_PER_MM,
        ));
        let slice_h = (bottom - top).max(0.0);
        let mut clip = PathBuilder::new();
        if let Some(rect) = PdfRect::from_xywh(0.0, 0.0, width, slice_h) {
            clip.push_rect(rect);
        }
        let clipped = match clip.finish() {
            Some(path) => {
                surface.push_clip_path(&path, &FillRule::NonZero);
                true
            }
            None => false,
        };
        for (section, offset) in sections.iter_mut().zip(&offsets) {
            let (start, end) = (*offset, offset + section.height);
            if end <= top || start >= bottom {
                continue;
            }
            // Where the section starts on this page, and how far into it the
            // page begins (in layout pixels).
            let dy = (start - top).max(0.0);
            let scroll = (top - start).max(0.0) / section.scale;
            let visible = (end.min(bottom) - start.max(top)).max(0.0);
            surface.push_transform(&Transform::from_translate(0.0, dy));
            section.doc.set_viewport_scroll(blitz_dom::Point {
                x: 0.0,
                y: scroll as f64,
            });
            let mut scene = pdf::PdfScene::new(&mut surface, &mut resources, 96.0);
            blitz_paint::paint_scene(
                &mut scene,
                &mut section.doc,
                section.scale as f64,
                width.ceil() as u32,
                visible.ceil().max(1.0) as u32,
                0,
                0,
            );
            scene.finish();
            section
                .doc
                .set_viewport_scroll(blitz_dom::Point { x: 0.0, y: 0.0 });
            surface.pop();
        }
        if clipped {
            surface.pop();
        }
        surface.pop();
        if let Some(footer) = &numbers {
            footer.draw(&mut surface, index + 1, page_count, &page);
        }
        surface.finish();
        pdf_page.finish();
    }
    let bytes = document
        .finish()
        .map_err(|err| anyhow::anyhow!("could not write the PDF: {err:?}"))?;
    Ok(Pdf {
        bytes,
        pages: page_count,
    })
}

/// Page numbers, centered in the bottom margin.
struct Footer {
    font: Font,
    data: &'static [u8],
}

/// Page-number size in points.
const FOOTER_PT: f32 = 8.0;

impl Footer {
    fn new(data: &'static [u8], page: &PageSetup) -> Option<Self> {
        // Below ~9 mm the numbers would crowd the text or the paper's edge.
        if page.margin_bottom_mm < 9.0 {
            return None;
        }
        let font = Font::new(data.into(), 0)?;
        Some(Self { font, data })
    }

    fn width_pt(&self, text: &str) -> f32 {
        use skrifa::MetadataProvider as _;
        let Ok(font) = skrifa::FontRef::new(self.data) else {
            return 0.0;
        };
        let charmap = font.charmap();
        let metrics = font.glyph_metrics(
            skrifa::instance::Size::new(FOOTER_PT),
            skrifa::instance::LocationRef::default(),
        );
        text.chars()
            .filter_map(|c| charmap.map(c))
            .filter_map(|g| metrics.advance_width(g))
            .sum()
    }

    fn draw(
        &self,
        surface: &mut krilla::surface::Surface<'_>,
        n: usize,
        of: usize,
        page: &PageSetup,
    ) {
        let text = format!("{n} / {of}");
        let x = (page.width_mm * PT_PER_MM - self.width_pt(&text)) / 2.0;
        // Baseline a little below the middle of the bottom margin.
        let y = (page.height_mm - page.margin_bottom_mm * 0.45) * PT_PER_MM;
        surface.set_fill(Some(Fill {
            paint: krilla::color::rgb::Color::new(0x70, 0x70, 0x70).into(),
            ..Fill::default()
        }));
        surface.draw_text(
            Point::from_xy(x, y),
            self.font.clone(),
            FOOTER_PT,
            &text,
            false,
            TextDirection::Auto,
        );
    }
}

#[cfg(test)]
mod tests;
