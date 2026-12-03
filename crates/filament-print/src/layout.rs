//! Laying out printed documents with Blitz and choosing page breaks.

use crate::Section;
use crate::net::{Tracker, TrackingNet};
use blitz_dom::{BaseDocument, DocumentConfig, FontContext, Node, UserAgentStylesheet, local_name};
use blitz_html::DocumentHtmlParser;
use blitz_traits::shell::{ColorScheme, Viewport};
use fontique::{Blob, Collection, CollectionOptions, SourceCache};
use std::sync::Arc;
use std::time::Instant;

/// Documents wider than the page are scaled down to fit, but not below this.
const MIN_SHRINK: f32 = 0.4;
/// A page break moves up to the top of a line it would cut, unless that
/// leaves the page less full than this.
const MIN_FILL: f32 = 0.4;
/// Resolve passes while waiting for resources (each can start new fetches:
/// stylesheets, fonts, background images).
const MAX_RESOURCE_PASSES: usize = 6;

/// Something a page break should not cut: a line of text or an image, in
/// page pixels from the top of its section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Atom {
    pub top: f32,
    pub bottom: f32,
    /// A heading line, which should not end a page.
    pub keep_with_next: bool,
}

/// One section, laid out.
pub(crate) struct LaidOut {
    pub doc: BaseDocument,
    /// Page pixels per layout pixel (below 1 when shrunk to fit).
    pub scale: f32,
    /// Height in page pixels.
    pub height: f32,
    pub atoms: Vec<Atom>,
}

/// The system fonts, Blitz's list-bullet font and `extra` fonts.
pub(crate) fn font_context(extra: &[&'static [u8]]) -> FontContext {
    let mut collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: true,
    });
    collection.register_fonts(Blob::new(Arc::new(blitz_dom::BULLET_FONT)), None);
    for bytes in extra {
        collection.register_fonts(Blob::new(Arc::new(*bytes)), None);
    }
    FontContext {
        source_cache: SourceCache::new_shared(),
        collection,
    }
}

/// Parses HTML the way browsers parse `text/html`: always as HTML, never
/// sniffed as XML (Blitz's own `from_html` would parse an XHTML-doctype email
/// as XML). Scripts never run, so `<noscript>` content shows.
fn parse_html(html: &str, config: DocumentConfig) -> BaseDocument {
    use html5ever::tendril::TendrilSink as _;
    let mut doc = BaseDocument::new(config);
    let mut mutator = doc.mutate();
    let opts = html5ever::ParseOpts {
        tree_builder: html5ever::tree_builder::TreeBuilderOpts {
            scripting_enabled: false,
            drop_doctype: true,
            ..Default::default()
        },
        ..Default::default()
    };
    html5ever::parse_document(DocumentHtmlParser::new(&mut mutator), opts).one(html);
    drop(mutator);
    doc
}

/// Lays out every section at `width` page pixels, with `page_height` as the
/// viewport height, waiting until `deadline` for the resources they load.
pub(crate) fn lay_out(
    sections: &[Section],
    fonts: &FontContext,
    width: f32,
    page_height: f32,
    deadline: Instant,
) -> Vec<LaidOut> {
    let tracker = Arc::new(Tracker::default());
    let mut docs: Vec<BaseDocument> = sections
        .iter()
        .map(|section| {
            let net = section.net.clone().map(|inner| {
                Arc::new(TrackingNet {
                    inner,
                    tracker: tracker.clone(),
                }) as Arc<dyn blitz_traits::net::NetProvider>
            });
            let config = DocumentConfig {
                viewport: Some(viewport(width, page_height, 1.0)),
                base_url: section.base_url.clone(),
                ua_stylesheets: vec![
                    UserAgentStylesheet::default_sheet(),
                    UserAgentStylesheet::parse(&section.css),
                ],
                net_provider: net,
                font_ctx: Some(fonts.clone()),
                ..Default::default()
            };
            parse_html(&section.html, config)
        })
        .collect();

    // Parsing starts image fetches; resolving starts those of stylesheets,
    // fonts and backgrounds. Resolve until nothing new is loading.
    for _ in 0..MAX_RESOURCE_PASSES {
        for doc in &mut docs {
            doc.resolve(0.0);
        }
        if tracker.pending() == 0 || !tracker.wait_idle(deadline) {
            break;
        }
    }
    for doc in &mut docs {
        doc.resolve(0.0);
    }

    docs.into_iter()
        .map(|mut doc| {
            let scale = shrink_to_fit(&mut doc, width, page_height);
            let root = doc.root_element();
            let height = root
                .scroll_height()
                .max(root.final_layout().size.height)
                .max(0.0)
                * scale;
            let atoms = collect_atoms(&doc, scale, page_height);
            LaidOut {
                doc,
                scale,
                height,
                atoms,
            }
        })
        .collect()
}

fn viewport(width: f32, height: f32, scale: f32) -> Viewport {
    Viewport::new(
        (width * scale).round().max(1.0) as u32,
        (height * scale).round().max(1.0) as u32,
        scale,
        ColorScheme::Light,
    )
}

/// Lays the document out wider when its content overflows `width` (a fixed
/// 800 px newsletter on a 680 px page), returning the scale that fits that
/// layout back into `width`.
fn shrink_to_fit(doc: &mut BaseDocument, width: f32, page_height: f32) -> f32 {
    let mut scale = 1.0;
    for _ in 0..2 {
        let content = doc.root_element().scroll_width();
        let needed = width / content.max(1.0);
        if content <= width / scale + 0.5 || needed >= scale {
            break;
        }
        scale = needed.max(MIN_SHRINK);
        // A layout `width / scale` wide, painted at `scale`.
        doc.set_viewport(viewport(width / scale, page_height / scale, scale));
        doc.resolve(0.0);
    }
    scale
}

fn is_heading(node: &Node) -> bool {
    [
        local_name!("h1"),
        local_name!("h2"),
        local_name!("h3"),
        local_name!("h4"),
        local_name!("h5"),
        local_name!("h6"),
    ]
    .iter()
    .any(|name| node.data.is_element_with_tag_name(name))
}

fn in_heading(doc: &BaseDocument, node: &Node) -> bool {
    let mut current = Some(node);
    for _ in 0..4 {
        let Some(n) = current else { return false };
        if is_heading(n) {
            return true;
        }
        current = n.parent.and_then(|id| doc.get_node(id));
    }
    false
}

fn is_replaced(node: &Node) -> bool {
    [
        local_name!("img"),
        local_name!("svg"),
        local_name!("canvas"),
        local_name!("video"),
        local_name!("iframe"),
        local_name!("object"),
        local_name!("embed"),
    ]
    .iter()
    .any(|name| node.data.is_element_with_tag_name(name))
}

/// The lines of text and the images of `doc`, in page pixels. Anything
/// nearly a page tall or taller is left out: it has to be cut anyway.
fn collect_atoms(doc: &BaseDocument, scale: f32, page_height: f32) -> Vec<Atom> {
    let mut atoms = Vec::new();
    let mut push = |top: f32, bottom: f32, keep_with_next: bool| {
        let (top, bottom) = (top * scale, bottom * scale);
        if top.is_finite() && bottom.is_finite() && bottom > top && bottom - top < page_height * 0.9
        {
            atoms.push(Atom {
                top,
                bottom,
                keep_with_next,
            });
        }
    };
    for (_, node) in doc.tree().iter() {
        if !node.flags.is_in_document() {
            continue;
        }
        let Some(element) = node.element_data() else {
            continue;
        };
        let layout = node.final_layout();
        if layout.size.width <= 0.0 && layout.size.height <= 0.0 {
            continue;
        }
        if node.flags.is_inline_root()
            && let Some(text) = &element.inline_layout_data
        {
            let origin = node.absolute_position(0.0, 0.0);
            let top = origin.y
                + layout.padding.top
                + layout.border.top
                + text.content_box_subpixel_offset.y
                + text.block_offset;
            let keep = in_heading(doc, node);
            for line in text.layout.lines() {
                let m = line.metrics();
                push(
                    top + m.block_min_coord.min(m.content_block_min_coord),
                    top + m.block_max_coord.max(m.content_block_max_coord),
                    keep,
                );
            }
        } else if is_replaced(node) {
            let origin = node.absolute_position(0.0, 0.0);
            push(origin.y, origin.y + layout.size.height, false);
        }
    }
    atoms.sort_by(|a, b| a.top.total_cmp(&b.top));
    atoms
}

/// Where pages start and end: `[0, b1, b2, …, total]`, each page at most
/// `page_height` tall. A break that would cut a line or an image moves up
/// to its top, and one right below a heading moves above the heading, as
/// long as the page stays at least [`MIN_FILL`] full.
pub(crate) fn page_breaks(atoms: &[Atom], total: f32, page_height: f32) -> Vec<f32> {
    let mut breaks = vec![0.0];
    let mut start = 0.0f32;
    while total - start > page_height + 0.5 {
        let limit = start + page_height;
        let floor = start + page_height * MIN_FILL;
        let mut cut = limit;
        // Move above anything the cut goes through; moving can land inside
        // another atom (a taller neighbor in the next column), so repeat.
        loop {
            let above = atoms
                .iter()
                .filter(|a| a.top < cut - 0.01 && a.bottom > cut + 0.01 && a.top > start)
                .map(|a| a.top)
                .reduce(f32::min);
            match above {
                Some(top) if top >= floor => cut = top,
                _ => break,
            }
        }
        // Don't leave a heading at the foot of the page.
        loop {
            let last = atoms
                .iter()
                .filter(|a| a.bottom <= cut + 0.01 && a.top > start)
                .max_by(|a, b| a.bottom.total_cmp(&b.bottom));
            match last {
                Some(a) if a.keep_with_next && a.top >= floor && a.top < cut => cut = a.top,
                _ => break,
            }
        }
        if cut - start < 1.0 {
            cut = limit;
        }
        breaks.push(cut);
        start = cut;
    }
    breaks.push(total.max(start));
    breaks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(top: f32, h: f32) -> Atom {
        Atom {
            top,
            bottom: top + h,
            keep_with_next: false,
        }
    }

    #[test]
    fn short_content_is_one_page() {
        assert_eq!(page_breaks(&[], 500.0, 1000.0), vec![0.0, 500.0]);
        assert_eq!(page_breaks(&[], 0.0, 1000.0), vec![0.0, 0.0]);
    }

    #[test]
    fn breaks_fall_between_lines() {
        // 20 px lines every 20 px: a 1000 px page ends exactly between two.
        let lines: Vec<Atom> = (0..120).map(|i| line(i as f32 * 20.0, 20.0)).collect();
        assert_eq!(
            page_breaks(&lines, 2400.0, 1000.0),
            vec![0.0, 1000.0, 2000.0, 2400.0]
        );
        // Offset by 7 px, the cut moves up to the top of the line it would split.
        let lines: Vec<Atom> = (0..120)
            .map(|i| line(7.0 + i as f32 * 20.0, 20.0))
            .collect();
        let breaks = page_breaks(&lines, 2407.0, 1000.0);
        assert_eq!(breaks[1], 987.0);
        assert_eq!(breaks[2], 1987.0);
        for pair in breaks.windows(2) {
            assert!(pair[1] - pair[0] <= 1000.0);
        }
    }

    #[test]
    fn a_tall_image_moves_to_the_next_page_unless_the_page_would_be_too_empty() {
        let image = line(700.0, 500.0);
        assert_eq!(
            page_breaks(&[image], 1500.0, 1000.0),
            vec![0.0, 700.0, 1500.0]
        );
        let image = line(100.0, 850.0);
        assert_eq!(
            page_breaks(&[image], 1500.0, 1000.0),
            vec![0.0, 1000.0, 1500.0]
        );
    }

    #[test]
    fn headings_stay_with_what_follows() {
        let mut atoms: Vec<Atom> = (0..48).map(|i| line(i as f32 * 20.0, 20.0)).collect();
        atoms.push(Atom {
            top: 960.0,
            bottom: 990.0,
            keep_with_next: true,
        });
        atoms.push(line(1000.0, 20.0));
        assert_eq!(
            page_breaks(&atoms, 1020.0, 1000.0),
            vec![0.0, 960.0, 1020.0]
        );
    }

    #[test]
    fn overlapping_columns_are_both_respected() {
        let atoms = [line(980.0, 40.0), line(970.0, 15.0), line(960.0, 30.0)];
        let breaks = page_breaks(&atoms, 1200.0, 1000.0);
        assert_eq!(breaks[1], 960.0);
    }
}
