//! Find in a rendered HTML message.
//!
//! The render worker searches the document's text the way it is laid out: each
//! inline formatting context (a paragraph, a table cell) is one run of text, so a
//! match may span `foo<b>bar</b>`. For every match it reports the rectangles of the
//! line boxes it covers, measured like Blitz's own selection highlight, in CSS px of
//! the document. Text that isn't painted (`display: none`, `visibility: hidden`,
//! `opacity: 0`, clipped away like a preheader's `max-height: 0`) isn't found.
//!
//! The view draws the marks over its tiles ([`paint_marks`]), so moving the current
//! match or changing the colours never re-renders a tile.

use super::{TileStore, tiles::LayoutKey};
use blitz_dom::{BaseDocument, Node, NodeId, node::TextLayout};
use gpui::{Bounds, ContentMask, Corners, Hsla, Pixels, Point, Window, point, px, size};
use std::{
    collections::HashSet,
    fmt::Debug,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Finds matches in a piece of text: byte ranges, in order.
type Matcher = dyn Fn(&str) -> Vec<Range<usize>> + Send + Sync;

/// What to mark in a message: the words typed in Find, or the search the
/// conversation was found by.
#[derive(Clone)]
pub struct HtmlSearch {
    /// Tells searches apart; results carry it back.
    pub id: u64,
    matcher: Arc<Matcher>,
}

impl HtmlSearch {
    pub fn new(matcher: impl Fn(&str) -> Vec<Range<usize>> + Send + Sync + 'static) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            matcher: Arc::new(matcher),
        }
    }

    /// Find's search: `query`, ignoring case.
    pub fn text(query: &str) -> Self {
        let query = query.to_string();
        Self::new(move |hay| find_ranges(hay, &query))
    }

    fn ranges(&self, hay: &str) -> Vec<Range<usize>> {
        (self.matcher)(hay)
    }
}

/// Case-insensitive, non-overlapping byte ranges of `needle` in `hay`. A no-break
/// space matches a space (HTML mail is full of `&nbsp;`).
pub fn find_ranges(hay: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    let fold = |c: char| if c == '\u{a0}' { ' ' } else { c };
    // Lowercasing can change byte lengths, so match on chars and map back.
    let hay_chars: Vec<(usize, char)> = hay.char_indices().collect();
    let needle: Vec<char> = needle
        .chars()
        .flat_map(char::to_lowercase)
        .map(fold)
        .collect();
    let lower = |c: char| fold(c.to_lowercase().next().unwrap_or(c));
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay_chars.len() {
        if needle
            .iter()
            .enumerate()
            .all(|(k, n)| lower(hay_chars[i + k].1) == *n)
        {
            let start = hay_chars[i].0;
            let last = hay_chars[i + needle.len() - 1];
            out.push(start..last.0 + last.1.len_utf8());
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// A rectangle in CSS px of the document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CssRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl CssRect {
    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// What a search found in a document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// Each match, in reading order, as the line boxes it covers (more than one
    /// when it wraps).
    pub rects: Vec<Vec<CssRect>>,
    /// How many matches are in the email's quoted history: the shown matches
    /// inside it, or, while it is hidden, the matches in its text.
    pub quoted: usize,
}

/// The email's quoted history, to tell matches in it apart.
pub enum QuoteText {
    None,
    /// Left out of the document; its text.
    Hidden(String),
    /// Shown; the roots of its subtrees.
    Shown(HashSet<NodeId>),
}

/// Searches `doc`'s laid-out text.
pub fn search(doc: &BaseDocument, search: &HtmlSearch, quote: &QuoteText) -> Found {
    let mut found = Found::default();
    let root = doc.root_element().id;
    for id in inline_roots(doc) {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        let Some(text) = node
            .element_data()
            .and_then(|e| e.inline_layout_data.as_deref())
        else {
            continue;
        };
        let ranges = disjoint(search.ranges(&text.text));
        if ranges.is_empty() {
            continue;
        }
        let Some(frame) = frame(doc, node, root) else {
            continue;
        };
        for (rects, brush) in match_rects(text, &ranges, frame.text_origin) {
            let rects: Vec<CssRect> = rects.iter().filter_map(|r| frame.clip(r)).collect();
            if rects.is_empty() || brush.is_some_and(|b| !painted(doc, b)) {
                continue;
            }
            if let QuoteText::Shown(roots) = quote
                && brush.is_some_and(|b| in_subtrees(doc, b, roots))
            {
                found.quoted += 1;
            }
            found.rects.push(rects);
        }
    }
    if let QuoteText::Hidden(text) = quote {
        found.quoted = search.ranges(text).len();
    }
    found
}

/// The inline formatting contexts of the document's box tree, in order.
fn inline_roots(doc: &BaseDocument) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![doc.root_element().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if node
            .primary_styles()
            .is_some_and(|s| s.get_box().display.is_none())
        {
            continue;
        }
        if node.flags.is_inline_root()
            && node
                .element_data()
                .is_some_and(|e| e.inline_layout_data.is_some())
        {
            out.push(id);
        }
        if let Some(children) = &*node.layout_children.borrow() {
            stack.extend(children.iter().rev().copied());
        }
    }
    out
}

/// Ranges sorted, with overlapping ones joined (a search's words may overlap).
fn disjoint(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| r.start < r.end);
    ranges.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.start < last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// Whether a computed keyword is `Visible` (Stylo's `visibility` and `overflow`).
fn is_visible_keyword(value: impl Debug) -> bool {
    format!("{value:?}") == "Visible"
}

/// Whether the text styled by node `brush` (a match's start) is painted at all: it
/// is visible, and no element around it is fully transparent.
fn painted(doc: &BaseDocument, brush: NodeId) -> bool {
    let mut visibility_seen = false;
    let mut current = Some(brush);
    while let Some(id) = current {
        let Some(n) = doc.get_node(id) else {
            break;
        };
        if let Some(style) = n.primary_styles() {
            // `visibility` is inherited: the nearest element's is the text's.
            if !visibility_seen {
                if !is_visible_keyword(style.get_inherited_box().visibility) {
                    return false;
                }
                visibility_seen = true;
            }
            if style.get_effects().opacity <= 0.0 {
                return false;
            }
        }
        current = n.parent;
    }
    true
}

/// Where an inline root's text is, and what clips it, in CSS px of the document.
struct Frame {
    /// The origin of the text's line boxes.
    text_origin: (f32, f32),
    /// The visible area: left, top, right, bottom.
    clip: [f32; 4],
}

impl Frame {
    /// `r` cut to the visible area, or `None` when nothing of it shows.
    fn clip(&self, r: &CssRect) -> Option<CssRect> {
        let [l, t, rt, b] = self.clip;
        let x0 = r.x.max(l);
        let y0 = r.y.max(t);
        let x1 = r.right().min(rt);
        let y1 = r.bottom().min(b);
        (x1 - x0 >= 0.5 && y1 - y0 >= 0.5).then_some(CssRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    }
}

/// The frame of inline root `node`: its boxes are placed relative to their
/// containing blocks, and each of those that hides its overflow clips it.
fn frame(doc: &BaseDocument, node: &Node, root: NodeId) -> Option<Frame> {
    let mut chain = vec![node];
    while let Some(parent) = chain.last()?.containing_block() {
        chain.push(doc.get_node(parent)?);
        if chain.len() > 4096 {
            return None;
        }
    }
    // Border-box origins, from the top down.
    let mut origins = vec![(0.0f32, 0.0f32); chain.len()];
    let mut base = (0.0f32, 0.0f32);
    for (i, n) in chain.iter().enumerate().rev() {
        let at = n.unrounded_layout().location;
        let origin = (base.0 + at.x, base.1 + at.y);
        origins[i] = origin;
        let scroll = n.scroll_offset();
        base = (origin.0 - scroll.x as f32, origin.1 - scroll.y as f32);
    }
    let mut clip = [
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::INFINITY,
    ];
    for (n, origin) in chain.iter().zip(&origins) {
        if n.id == root {
            continue;
        }
        let Some(style) = n.primary_styles() else {
            continue;
        };
        let b = style.get_box();
        let (clip_x, clip_y) = (
            !is_visible_keyword(b.overflow_x),
            !is_visible_keyword(b.overflow_y),
        );
        let l = n.unrounded_layout();
        if clip_x {
            clip[0] = clip[0].max(origin.0 + l.border.left);
            clip[2] = clip[2].min(origin.0 + l.size.width - l.border.right);
        }
        if clip_y {
            clip[1] = clip[1].max(origin.1 + l.border.top);
            clip[3] = clip[3].min(origin.1 + l.size.height - l.border.bottom);
        }
    }
    let l = node.unrounded_layout();
    let scroll = node.scroll_offset();
    let block_offset = node
        .element_data()
        .and_then(|e| e.inline_layout_data.as_deref())
        .map_or(0.0, |t| t.block_offset);
    Some(Frame {
        text_origin: (
            origins[0].0 + l.padding.left + l.border.left - scroll.x as f32,
            origins[0].1 + l.padding.top + l.border.top - scroll.y as f32 + block_offset,
        ),
        clip,
    })
}

/// The line boxes each of `ranges` (sorted, disjoint byte ranges of `text.text`)
/// covers, offset by `origin`, with the node of the text where it starts. Measured
/// like Parley's selection geometry, which Blitz paints selections with: a line
/// box's height, and the advances of the clusters inside the range.
fn match_rects(
    text: &TextLayout,
    ranges: &[Range<usize>],
    origin: (f32, f32),
) -> Vec<(Vec<CssRect>, Option<NodeId>)> {
    let layout = &text.layout;
    let scale = layout.scale();
    let mut out: Vec<(Vec<CssRect>, Option<NodeId>)> = vec![(Vec::new(), None); ranges.len()];
    if !scale.is_finite() || scale <= 0.0 {
        return out;
    }
    let range_at = |at: usize| {
        let i = ranges.partition_point(|r| r.end <= at);
        (i < ranges.len() && ranges[i].start <= at).then_some(i)
    };
    for line in layout.lines() {
        let span = line.text_range();
        let first = ranges.partition_point(|r| r.end <= span.start);
        if first >= ranges.len() || ranges[first].start >= span.end {
            continue;
        }
        let m = line.metrics();
        let top = m.block_min_coord.min(m.content_block_min_coord);
        let bottom = m.block_max_coord.max(m.content_block_max_coord);
        let mut segments: Vec<(usize, f32, f32)> = Vec::new();
        let mut open: Option<(usize, f32)> = None;
        let mut x = m.offset + m.inline_min_coord;
        for run in line.runs() {
            for cluster in run.visual_clusters() {
                let at = cluster.text_range().start;
                let k = range_at(at);
                if open.is_none_or(|(o, _)| Some(o) != k) {
                    if let Some((o, x0)) = open.take() {
                        segments.push((o, x0, x));
                    }
                    if let Some(k) = k {
                        open = Some((k, x));
                        out[k].1.get_or_insert(cluster.style().brush.id);
                    }
                }
                x += cluster.advance();
            }
        }
        if let Some((o, x0)) = open {
            segments.push((o, x0, x));
        }
        for (k, x0, x1) in segments {
            out[k].0.push(CssRect {
                x: origin.0 + x0.min(x1) / scale,
                y: origin.1 + top / scale,
                w: (x1 - x0).abs() / scale,
                h: (bottom - top) / scale,
            });
        }
    }
    for (rects, _) in &mut out {
        merge_line_rects(rects);
    }
    out
}

/// Joins the pieces of a match that sit side by side on one line (a match that
/// crosses a change of direction comes in pieces), keeping lines apart.
pub fn merge_line_rects(rects: &mut Vec<CssRect>) {
    rects.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    let mut out: Vec<CssRect> = Vec::with_capacity(rects.len());
    for r in rects.drain(..) {
        if let Some(last) = out.last_mut()
            && (last.y - r.y).abs() < 0.5
            && (last.h - r.h).abs() < 0.5
            && r.x <= last.right() + 0.5
        {
            let right = last.right().max(r.right());
            last.w = right - last.x;
            continue;
        }
        out.push(r);
    }
    *rects = out;
}

/// Whether `id` is one of `roots` or inside one.
fn in_subtrees(doc: &BaseDocument, id: NodeId, roots: &HashSet<NodeId>) -> bool {
    let mut current = Some(id);
    while let Some(id) = current {
        if roots.contains(&id) {
            return true;
        }
        current = doc.get_node(id).and_then(|n| n.parent);
    }
    false
}

/// How the view draws marks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkColors {
    /// Every match.
    pub fill: Hsla,
    /// The current match: a stronger fill and an outline.
    pub current: Hsla,
    pub outline: Hsla,
}

impl Default for MarkColors {
    fn default() -> Self {
        let none = gpui::transparent_black();
        Self {
            fill: none,
            current: none,
            outline: none,
        }
    }
}

/// The view's side of a search: what it asked for and what came back.
#[derive(Default)]
pub(super) struct Marks {
    /// The search the worker was given.
    pub sent: Option<u64>,
    /// Its latest results, and the layout they were measured in.
    pub found: Option<(LayoutKey, Found)>,
    pub current: Option<usize>,
    pub colors: MarkColors,
}

impl Marks {
    /// The results of search `id`, when they are in.
    pub fn found(&self, id: u64) -> Option<&Found> {
        match (&self.found, self.sent) {
            (Some((_, found)), Some(sent)) if sent == id => Some(found),
            _ => None,
        }
    }
}

/// Logical px from the document's top-left: the rects of match `index` times the
/// layout's zoom, or `None` when they were measured in another layout.
pub(super) fn match_rects_px(store: &TileStore, index: usize) -> Option<Vec<Bounds<Pixels>>> {
    let (key, found) = store.marks.found.as_ref()?;
    if store.key != Some(*key) {
        return None;
    }
    let zoom = key.zoom();
    Some(
        found
            .rects
            .get(index)?
            .iter()
            .map(|r| scaled(r, zoom, point(px(0.0), px(0.0))))
            .collect(),
    )
}

fn scaled(r: &CssRect, zoom: f32, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds {
        origin: point(origin.x + px(r.x * zoom), origin.y + px(r.y * zoom)),
        size: size(px(r.w * zoom), px(r.h * zoom)),
    }
}

/// Draws the marks over the tiles of the current layout, with the document's
/// top-left at `origin`. Tiles of an older layout (shown while a new one renders)
/// get none: the marks would land beside their text.
pub(super) fn paint_marks(store: &TileStore, origin: Point<Pixels>, window: &mut Window) {
    let marks = &store.marks;
    let Some((key, found)) = &marks.found else {
        return;
    };
    if store.key != Some(*key) || found.rects.is_empty() {
        return;
    }
    let zoom = key.zoom();
    let mask = window.content_mask().bounds;
    // A little room around the glyphs; the current match's outline sits outside them.
    let pad = px(1.0);
    for tile in store.tiles.values() {
        let tile_bounds = Bounds {
            origin: point(origin.x, origin.y + px(tile.y_css)),
            size: size(px(tile.w_css), px(tile.h_css)),
        };
        if !tile_bounds.intersects(&mask) {
            continue;
        }
        let (top, bottom) = (tile.y_css / zoom, (tile.y_css + tile.h_css) / zoom);
        window.with_content_mask(
            Some(ContentMask {
                bounds: tile_bounds,
            }),
            |window| {
                for (index, rects) in found.rects.iter().enumerate() {
                    let current = marks.current == Some(index);
                    for r in rects.iter().filter(|r| r.y < bottom && r.bottom() > top) {
                        let b = scaled(r, zoom, origin);
                        if current {
                            let b = Bounds {
                                origin: point(b.origin.x - pad * 2.0, b.origin.y),
                                size: size(b.size.width + pad * 4.0, b.size.height),
                            };
                            window.paint_quad(gpui::quad(
                                b,
                                Corners::all(px(3.0)),
                                marks.colors.current,
                                px(1.5),
                                marks.colors.outline,
                                gpui::BorderStyle::Solid,
                            ));
                        } else {
                            let b = Bounds {
                                origin: point(b.origin.x - pad, b.origin.y),
                                size: size(b.size.width + pad * 2.0, b.size.height),
                            };
                            window.paint_quad(gpui::quad(
                                b,
                                Corners::all(px(2.0)),
                                marks.colors.fill,
                                px(0.0),
                                gpui::transparent_black(),
                                gpui::BorderStyle::Solid,
                            ));
                        }
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_view::{HtmlPalette, email_ua_stylesheet, parse_email_html, quotes};
    use blitz_dom::{DocumentConfig, UserAgentStylesheet};
    use blitz_traits::shell::{ColorScheme, Viewport};
    use filament_ui::FilamentTheme;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> CssRect {
        CssRect { x, y, w, h }
    }

    #[test]
    fn matches_ignore_case_and_treat_nbsp_as_a_space() {
        assert_eq!(
            find_ranges("Hello hello HELLO", "hello"),
            vec![0..5, 6..11, 12..17]
        );
        assert_eq!(find_ranges("aaaa", "aa"), vec![0..2, 2..4]);
        assert!(find_ranges("abc", "").is_empty());
        let hay = "Order\u{a0}number 42";
        assert_eq!(
            find_ranges(hay, "order number"),
            vec![0..hay.find(" 42").unwrap()]
        );
    }

    #[test]
    fn overlapping_ranges_are_joined() {
        assert_eq!(disjoint(vec![5..9, 0..3, 2..4, 9..9]), vec![0..4, 5..9]);
        assert_eq!(disjoint(vec![0..3, 3..5]), vec![0..3, 3..5]);
    }

    #[test]
    fn pieces_on_one_line_are_joined_and_lines_kept_apart() {
        let mut rects = vec![
            rect(40.0, 0.0, 10.0, 20.0),
            rect(10.0, 20.0, 30.0, 20.0),
            rect(10.0, 0.0, 30.0, 20.0),
            // Same line, but not touching: stays apart.
            rect(80.0, 0.0, 5.0, 20.0),
        ];
        merge_line_rects(&mut rects);
        assert_eq!(
            rects,
            vec![
                rect(10.0, 0.0, 40.0, 20.0),
                rect(80.0, 0.0, 5.0, 20.0),
                rect(10.0, 20.0, 30.0, 20.0),
            ]
        );
    }

    #[test]
    fn clipping_drops_what_does_not_show() {
        let frame = Frame {
            text_origin: (0.0, 0.0),
            clip: [0.0, 0.0, 100.0, 50.0],
        };
        assert_eq!(
            frame.clip(&rect(90.0, 10.0, 20.0, 10.0)),
            Some(rect(90.0, 10.0, 10.0, 10.0))
        );
        assert_eq!(frame.clip(&rect(10.0, 60.0, 20.0, 10.0)), None);
        assert_eq!(frame.clip(&rect(10.0, 10.0, 0.0, 10.0)), None);
    }

    /// Parses and lays out `html` at 600 CSS px, as the worker does.
    fn laid_out(html: &str, hide_quotes: bool) -> (BaseDocument, QuoteText) {
        let palette = HtmlPalette::from_theme(&FilamentTheme::light());
        let config = DocumentConfig {
            viewport: Some(Viewport::new(600, 800, 1.0, ColorScheme::Light)),
            ua_stylesheets: vec![
                UserAgentStylesheet::default_sheet(),
                email_ua_stylesheet(&palette),
            ],
            font_ctx: Some(crate::html_view::worker::document_fonts()),
            ..Default::default()
        };
        let mut doc = parse_email_html(html, config);
        let quote = if hide_quotes {
            quotes::hide_quoted_history(&mut doc).map_or(QuoteText::None, QuoteText::Hidden)
        } else {
            quotes::quoted_history(&doc).map_or(QuoteText::None, |roots| {
                QuoteText::Shown(roots.into_iter().collect())
            })
        };
        doc.handle_messages();
        doc.resolve(0.0);
        (doc, quote)
    }

    fn find(html: &str, query: &str, hide_quotes: bool) -> Found {
        let (doc, quote) = laid_out(html, hide_quotes);
        search(&doc, &HtmlSearch::text(query), &quote)
    }

    #[test]
    fn a_match_spans_inline_elements() {
        let found = find(
            r#"<body style="margin:0"><p style="margin:10px 0 0 0;font-size:14px;line-height:20px">
                Say foo <b>bar</b> twice: foo bar.</p></body>"#,
            "FOO BAR",
            false,
        );
        assert_eq!(found.rects.len(), 2, "{found:?}");
        let first = &found.rects[0];
        assert_eq!(first.len(), 1, "one line: {first:?}");
        let r = first[0];
        // On the paragraph's first line, 10px down, a line box tall.
        assert!(
            (r.y - 10.0).abs() < 1.0 && (r.h - 20.0).abs() < 1.0,
            "{r:?}"
        );
        // "foo bar" is a few words wide, after "Say ".
        assert!(r.x > 10.0 && r.w > 30.0 && r.w < 120.0, "{r:?}");
        let second = found.rects[1][0];
        assert!(second.x > r.right(), "{second:?} after {r:?}");
        assert_eq!(found.quoted, 0);
    }

    #[test]
    fn a_wrapped_match_has_a_rect_per_line() {
        let found = find(
            r#"<body style="margin:0"><div style="width:60px;font-size:14px;line-height:20px">
                alpha beta</div></body>"#,
            "alpha beta",
            false,
        );
        assert_eq!(found.rects.len(), 1, "{found:?}");
        let rects = &found.rects[0];
        assert_eq!(rects.len(), 2, "{rects:?}");
        assert!(rects[1].y >= rects[0].bottom() - 0.5, "{rects:?}");
    }

    #[test]
    fn hidden_text_is_not_found() {
        let found = find(
            r#"<body><div style="display:none">needle</div>
                <div style="max-height:0;overflow:hidden">needle</div>
                <span style="visibility:hidden">needle</span>
                <div style="opacity:0"><p>needle</p></div>
                <style>.needle { color: red }</style>
                <p>one needle shows</p></body>"#,
            "needle",
            false,
        );
        assert_eq!(found.rects.len(), 1, "{found:?}");
    }

    const REPLY: &str = r#"<body><div dir="ltr">Friday works, see the agenda.</div><br>
        <div class="gmail_quote"><div dir="ltr" class="gmail_attr">On Mon, Priya wrote:<br></div>
        <blockquote class="gmail_quote"><div dir="ltr">Can we go over the agenda on
        Friday?</div></blockquote></div></body>"#;

    #[test]
    fn hidden_quoted_history_is_counted_but_not_marked() {
        let found = find(REPLY, "agenda", true);
        assert_eq!(found.rects.len(), 1, "{found:?}");
        assert_eq!(found.quoted, 1);
        let found = find(REPLY, "friday", true);
        assert_eq!((found.rects.len(), found.quoted), (1, 1));
        let found = find(REPLY, "works", true);
        assert_eq!((found.rects.len(), found.quoted), (1, 0));
    }

    #[test]
    fn shown_quoted_history_is_marked_and_counted() {
        let found = find(REPLY, "agenda", false);
        assert_eq!((found.rects.len(), found.quoted), (2, 1), "{found:?}");
        // In reading order: the reply's own match first.
        assert!(found.rects[0][0].y < found.rects[1][0].y);
    }
}
