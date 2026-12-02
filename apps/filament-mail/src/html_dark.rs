//! Dark-mode adaptation for HTML email designed for light backgrounds.
//!
//! [`dark_support`] tells how an email handles dark mode itself. One that
//! declares a dark `color-scheme` is rendered as-is. One with only
//! `prefers-color-scheme: dark` rules is adapted like a light email, with those
//! rules applied, unless they already make it dark: such rules often restyle
//! only a few elements. [`adapt_for_dark`] reads the computed colors of a
//! resolved Blitz document and rewrites them for a dark reading pane:
//!
//! - light backgrounds are mirrored in OKLab lightness into a band just above the
//!   palette background (white becomes the palette background, light greys become
//!   slightly lighter darks), keeping hue with reduced chroma;
//! - text that was dark on a light background is mirrored to light text with the
//!   same contrast it had originally, clamped to at least 4.5:1 (WCAG AA) against
//!   its new effective background; other text is only nudged when it falls below
//!   4.5:1;
//! - saturated mid-lightness backgrounds (buttons, banners) keep their color, and
//!   are darkened or lightened along their own hue only if their text can't
//!   otherwise reach 4.5:1;
//! - borders, outlines and explicit text-decoration colors follow like text, but
//!   keep their original contrast without a minimum (so subtle separators stay
//!   subtle) and keep their alpha.
//!
//! Text color means the color text paints with: `-webkit-text-fill-color` when
//! one is set, else `color`. Both are rewritten.
//!
//! Images, inline SVG and anything sitting on a `background-image` (or gradient)
//! are left alone.
//!
//! The changes are appended to each element's inline `style` attribute as
//! `!important` declarations: inline `!important` beats the author `!important`
//! rules common in email templates, which `BaseDocument::set_style_property`
//! (normal importance) would lose to.

use std::collections::HashMap;
use std::fmt::{self, Write as _};

use blitz_dom::util::ToColorColor as _;
use blitz_dom::{BaseDocument, CopyStyleGetters as _, NodeData, NodeId, QualName, local_name, ns};

/// Colors of the dark reading pane, as sRGB 0-255.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DarkPalette {
    /// Background the user agent stylesheet paints on `html`.
    pub bg: [u8; 3],
    /// Default text color of the user agent stylesheet.
    pub fg: [u8; 3],
    /// Default link color of the user agent stylesheet.
    pub link: [u8; 3],
}

/// How an email handles dark mode itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DarkSupport {
    /// Not at all: a light design.
    None,
    /// Only `prefers-color-scheme: dark` media queries. They apply in the dark
    /// theme but may restyle just a few elements (some templates ship a single
    /// rule, for clients that invert everything else), so the email can still
    /// be a light design.
    MediaQuery,
    /// A dark `color-scheme`: a `color-scheme` (or `supported-color-schemes`)
    /// meta tag that includes `dark`, or a CSS `color-scheme` that includes
    /// `dark` on `:root`/`html`/`body`. Such an email is rendered as-is.
    ColorScheme,
}

pub fn dark_support(raw_html: &str) -> DarkSupport {
    let s = raw_html.to_ascii_lowercase();
    if meta_declares_dark(&s) || css_color_scheme_declares_dark(&s) {
        DarkSupport::ColorScheme
    } else if has_prefers_dark_query(&s) {
        DarkSupport::MediaQuery
    } else {
        DarkSupport::None
    }
}

/// Rewrites the colors of a light email for a dark background.
///
/// Call after the doc has been resolved at least once (styles + layout) with a
/// dark color scheme, so the email's own `prefers-color-scheme: dark` rules
/// apply. Returns true if it changed anything, in which case the caller
/// resolves again. Returns false without touching the document when `support`
/// is [`DarkSupport::ColorScheme`], when the content already sits mostly on
/// dark backgrounds, or, for [`DarkSupport::MediaQuery`], when the email's dark
/// rules left nothing light.
pub fn adapt_for_dark(doc: &mut BaseDocument, palette: &DarkPalette, support: DarkSupport) -> bool {
    if support == DarkSupport::ColorScheme {
        return false;
    }
    let pal = Pal::new(palette);
    let Some(writes) = plan(doc, &pal, support == DarkSupport::MediaQuery) else {
        return false;
    };
    if writes.is_empty() {
        return false;
    }
    let style_attr = QualName::new(None, ns!(), local_name!("style"));
    let mut mutator = doc.mutate();
    for (node_id, style) in writes {
        mutator.set_attribute(node_id, style_attr.clone(), &style);
    }
    true
}

// ---------------------------------------------------------------------------
// Tuning

/// Minimum contrast for text against its effective background (WCAG AA).
const MIN_TEXT_CONTRAST: f32 = 4.5;
/// Borders keep their original contrast, but never more than this.
const MAX_BORDER_CONTRAST: f32 = 7.0;
/// Backgrounds at or above this OKLab lightness count as light and are remapped.
const LIGHT_BG_L: f32 = 0.6;
/// Backgrounds below this OKLab lightness count as dark.
const DARK_BG_L: f32 = 0.5;
/// Backgrounds with at least this OKLCH chroma (and not too light) are treated
/// as brand colors (buttons, banners) and keep their color.
const BRAND_MIN_CHROMA: f32 = 0.1;
const BRAND_MAX_L: f32 = 0.82;
/// Below this chroma a color counts as neutral and takes the palette's tint.
const NEUTRAL_CHROMA: f32 = 0.02;
/// Chroma kept when remapping light backgrounds; big areas get less.
const BG_CHROMA_KEEP: f32 = 0.7;
const BIG_BG_CHROMA_KEEP: f32 = 0.5;
/// Fraction of the root's area above which a background counts as big.
const BIG_AREA_FRACTION: f32 = 0.2;

/// Elements (and their subtrees) that are never recolored.
const SKIPPED_TAGS: &[&str] = &[
    "head", "script", "style", "template", "title", "meta", "link", "base", "br", "wbr", "img",
    "picture", "video", "audio", "canvas", "iframe", "object", "embed", "source", "track",
];

// ---------------------------------------------------------------------------
// Planning: one read-only pass over the document

type Rgb8 = [u8; 3];
type Rgba8 = [u8; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BgKind {
    /// Transparent, or the user agent's canvas color on `html`/`body`.
    None,
    /// A background image or gradient: neither it nor what sits on it changes.
    Image,
    /// Already dark; left alone.
    Dark,
    /// Mid lightness and unsaturated; left alone.
    Mid,
    /// Saturated mid lightness (a button or banner); keeps its hue.
    Brand,
    /// Light; mirrored to dark.
    Light,
}

struct Rec {
    node: NodeId,
    kind: BgKind,
    bg: Rgba8,
    new_bg: Option<Rgba8>,
    /// Effective (composited) background behind this element's content, before
    /// and after adaptation. The original assumes a white canvas, as the email's
    /// author did.
    eff_orig: Rgb8,
    eff_new: Rgb8,
    /// Whether the background behind this element went from light to dark, so
    /// dark-on-light content should be mirrored.
    mirror: bool,
    /// Whether this element sits on a background image.
    on_image: bool,
    /// Nearest ancestor-or-self record with an opaque background.
    owner: Option<usize>,
    /// Nearest ancestor-or-self record that paints an opaque area (for the
    /// already-dark decision).
    painted: Option<usize>,
    /// Area of this element's opaque background not covered by descendants'.
    visible_area: f32,
    color_target: Rgba8,
    write_color: bool,
    /// Text paints with `-webkit-text-fill-color` here, so it is written too.
    fill_set: bool,
    borders: [Option<Rgba8>; 4],
    decoration: Option<Rgba8>,
    outline: Option<Rgba8>,
}

/// Computes the inline style rewrites, or `None` if the email is already dark.
/// `own_dark_rules`: the email's `prefers-color-scheme: dark` rules are applied.
fn plan(doc: &BaseDocument, pal: &Pal, own_dark_rules: bool) -> Option<Vec<(NodeId, String)>> {
    let root = doc.try_root_element()?;
    let root_size = root.final_layout().size;
    let root_area = (root_size.width * root_size.height).max(1.0);

    let mut solver = Solver::new(pal);
    let mut recs: Vec<Rec> = Vec::new();
    let mut stack: Vec<(NodeId, Option<usize>)> = vec![(root.id, None)];
    // Area where the user agent's canvas shows through.
    let mut canvas_area = root_area;
    // Whether dark (author-colored) text sits directly on the canvas: the author
    // assumed a white canvas.
    let mut canvas_has_dark_text = false;

    while let Some((node_id, parent)) = stack.pop() {
        let Some(node) = doc.get_node(node_id) else {
            continue;
        };
        let Some(element) = node.element_data() else {
            continue;
        };
        let tag = &*element.name.local;
        if element.name.ns == ns!(svg) || SKIPPED_TAGS.contains(&tag) {
            continue;
        }
        let Some(style) = node.primary_styles() else {
            continue;
        };

        let (p_orig, p_new, p_mirror, p_on_image, p_owner, p_painted, p_target) = match parent {
            Some(p) => {
                let r = &recs[p];
                let target = Some(r.color_target);
                (r.eff_orig, r.eff_new, r.mirror, r.on_image, r.owner, r.painted, target)
            }
            None => ([255; 3], pal.bg8, true, false, None, None, None),
        };
        let idx = recs.len();

        // Computed colors. `color` is the color text paints with:
        // `-webkit-text-fill-color` when one is set (it inherits), else `color`.
        let current = style.clone_color();
        let fill = &style.get_inherited_text()._webkit_text_fill_color;
        let fill_set = !fill.is_currentcolor();
        let color = to_rgba8(fill.resolve_to_absolute(&current).as_color_color());
        let background = style.get_background();
        let bg = to_rgba8(
            background
                .background_color
                .resolve_to_absolute(&current)
                .as_color_color(),
        );
        let has_image = background
            .background_image
            .0
            .iter()
            .any(|layer| !debug_is_none(layer));

        let is_canvas = matches!(tag, "html" | "body") && bg[3] == 255 && near(rgb(bg), pal.bg8);
        let kind = if has_image {
            BgKind::Image
        } else if bg[3] == 0 || is_canvas {
            BgKind::None
        } else {
            classify_bg(bg)
        };

        let size = node.final_layout().size;
        let area = size.width * size.height;
        let new_bg =
            (kind == BgKind::Light).then(|| remap_bg(bg, area / root_area > BIG_AREA_FRACTION, pal));
        let (eff_orig, eff_new) = if kind == BgKind::None {
            (p_orig, p_new)
        } else {
            (over(bg, p_orig), over(new_bg.unwrap_or(bg), p_new))
        };

        let opaque = kind != BgKind::None && bg[3] >= 128;
        let (mirror, on_image, owner) = if kind == BgKind::Image {
            (false, true, Some(idx))
        } else if opaque {
            (kind == BgKind::Light, false, Some(idx))
        } else {
            (p_mirror, p_on_image, p_owner)
        };
        let painted = if opaque || kind == BgKind::Image {
            match p_painted {
                Some(pp) => recs[pp].visible_area -= area,
                None => canvas_area -= area,
            }
            Some(idx)
        } else {
            p_painted
        };

        // Children: queue elements, and note whether this element holds text.
        let mut has_text = matches!(tag, "input" | "textarea" | "select" | "button");
        for &child_id in node.children.iter().rev() {
            match doc.get_node(child_id).map(|child| &child.data) {
                Some(NodeData::Element(_)) => stack.push((child_id, Some(idx))),
                Some(NodeData::Text(text)) => has_text |= !text.content.trim().is_empty(),
                _ => {}
            }
        }

        // Text color.
        let brand_owner = owner.filter(|&o| {
            let owner_kind = if o == idx { kind } else { recs[o].kind };
            owner_kind == BgKind::Brand
        });
        let mut new_bg = new_bg;
        let color_target = if on_image {
            color
        } else if let Some(o) = brand_owner {
            // On a kept brand color: move the text along its own direction, and if
            // that can't reach the minimum contrast, move the background instead.
            let (target, ok) = solver.text_on_kept_bg(color, eff_new);
            if !ok && has_text {
                let (original, planned) = if o == idx {
                    (bg, new_bg)
                } else {
                    (recs[o].bg, recs[o].new_bg)
                };
                let fixed = solver.bg_behind_text(original, rgb(target));
                // Several texts may ask; keep the strongest change.
                let shift = |c: Rgba8| (luminance8(rgb(c)) - luminance8(rgb(original))).abs();
                if planned.is_none_or(|planned| shift(fixed) > shift(planned)) {
                    if o == idx {
                        new_bg = Some(fixed);
                    } else {
                        recs[o].new_bg = Some(fixed);
                    }
                }
            }
            target
        } else {
            solver.text(color, eff_orig, eff_new, mirror)
        };

        if has_text
            && owner.is_none()
            && !on_image
            && !solver.is_ua_default(color)
            && contrast8(over(color, pal.bg8), pal.bg8) < MIN_TEXT_CONTRAST
        {
            canvas_has_dark_text = true;
        }

        // Inherited `color` is only right if the parent ends up with the same
        // value, so write it whenever this element's value differs from either
        // its original or its parent's.
        let write_color = color_target != color || p_target.is_some_and(|t| t != color_target);

        // Borders, outline, text decoration.
        let remap_lines = mirror && !on_image;
        let border = style.get_border();
        // Stylo keeps the computed width of a `none` border, so check both.
        let sides = [
            (
                border.border_top_style.none_or_hidden(),
                border.border_top_width.0.to_f64_px(),
                &border.border_top_color,
            ),
            (
                border.border_right_style.none_or_hidden(),
                border.border_right_width.0.to_f64_px(),
                &border.border_right_color,
            ),
            (
                border.border_bottom_style.none_or_hidden(),
                border.border_bottom_width.0.to_f64_px(),
                &border.border_bottom_color,
            ),
            (
                border.border_left_style.none_or_hidden(),
                border.border_left_width.0.to_f64_px(),
                &border.border_left_color,
            ),
        ];
        let mut borders = [None; 4];
        if remap_lines {
            for (slot, (hidden, width, side_color)) in borders.iter_mut().zip(sides) {
                if hidden || width <= 0.0 {
                    continue;
                }
                let c = to_rgba8(side_color.resolve_to_absolute(&current).as_color_color());
                if c[3] == 0 {
                    continue;
                }
                let target = solver.line(c, eff_orig, eff_new);
                *slot = (target != c).then_some(target);
            }
        }
        let outline = style.get_outline();
        let outline = (remap_lines
            && !outline.outline_style.none_or_hidden()
            && outline.outline_width.0.to_f64_px() > 0.0
            && !outline.outline_color.is_currentcolor())
        .then(|| to_rgba8(outline.outline_color.resolve_to_absolute(&current).as_color_color()))
        .filter(|c| c[3] > 0)
        .map(|c| (c, solver.line(c, eff_orig, eff_new)))
        .and_then(|(c, target)| (target != c).then_some(target));
        let text_style = style.get_text();
        let decoration = (!on_image
            && !text_style.text_decoration_line.is_empty()
            && !text_style.text_decoration_color.is_currentcolor())
        .then(|| {
            to_rgba8(
                text_style
                    .text_decoration_color
                    .resolve_to_absolute(&current)
                    .as_color_color(),
            )
        })
        .filter(|c| c[3] > 0)
        .map(|c| (c, solver.text(c, eff_orig, eff_new, mirror)))
        .and_then(|(c, target)| (target != c).then_some(target));

        recs.push(Rec {
            node: node_id,
            kind,
            bg,
            new_bg,
            eff_orig,
            eff_new,
            mirror,
            on_image,
            owner,
            painted,
            visible_area: if painted == Some(idx) { area } else { 0.0 },
            color_target,
            write_color,
            fill_set,
            borders,
            decoration,
            outline,
        });
    }

    // Already dark? Weigh the visible area of light against dark backgrounds.
    let (mut light_area, mut dark_area) = (0.0f32, 0.0f32);
    for rec in &recs {
        let visible = rec.visible_area.max(0.0);
        match rec.kind {
            BgKind::Light => light_area += visible,
            BgKind::Dark => dark_area += visible,
            _ => {}
        }
    }
    if canvas_has_dark_text {
        light_area += canvas_area.max(0.0);
    }
    if dark_area > light_area {
        return None;
    }
    // The email's own dark rules left no light background and no dark text on
    // the canvas: they did the job, perhaps relying on the dark canvas, and
    // mirroring their light text as if it sat on white would only dim it.
    if own_dark_rules && light_area <= 0.0 {
        return None;
    }

    let mut writes = Vec::new();
    for rec in &recs {
        let mut decls = String::new();
        if let Some(new_bg) = rec.new_bg.filter(|&c| c != rec.bg) {
            push_decl(&mut decls, "background-color", new_bg);
        }
        if rec.write_color {
            push_decl(&mut decls, "color", rec.color_target);
            if rec.fill_set {
                // The same color rather than `currentcolor`, so descendants that
                // inherit the fill keep painting what was planned for them.
                push_decl(&mut decls, "-webkit-text-fill-color", rec.color_target);
            }
        }
        const SIDES: [&str; 4] = [
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ];
        for (prop, c) in SIDES.iter().zip(rec.borders) {
            if let Some(c) = c {
                push_decl(&mut decls, prop, c);
            }
        }
        if let Some(c) = rec.outline {
            push_decl(&mut decls, "outline-color", c);
        }
        if let Some(c) = rec.decoration {
            push_decl(&mut decls, "text-decoration-color", c);
        }
        if decls.is_empty() {
            continue;
        }
        let existing = doc
            .get_node(rec.node)
            .and_then(|node| node.attr(local_name!("style")))
            .unwrap_or("");
        writes.push((rec.node, merge_style(existing, &decls)));
    }
    Some(writes)
}

/// Whether a computed `background-image` layer is `none`. Stylo's `Image`
/// implements `Debug` by serializing to CSS; only the first few bytes are kept.
fn debug_is_none(layer: &impl fmt::Debug) -> bool {
    struct Prefix {
        buf: [u8; 5],
        len: usize,
    }
    impl fmt::Write for Prefix {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            for byte in s.bytes() {
                if self.len == self.buf.len() {
                    return Err(fmt::Error);
                }
                self.buf[self.len] = byte;
                self.len += 1;
            }
            Ok(())
        }
    }
    let mut prefix = Prefix { buf: [0; 5], len: 0 };
    let _ = write!(prefix, "{layer:?}");
    &prefix.buf[..prefix.len] == b"none"
}

fn classify_bg(c: Rgba8) -> BgKind {
    let [l, a, b] = oklab(to_f(rgb(c)));
    let chroma = a.hypot(b);
    if l < DARK_BG_L {
        BgKind::Dark
    } else if chroma >= BRAND_MIN_CHROMA && l <= BRAND_MAX_L {
        BgKind::Brand
    } else if l < LIGHT_BG_L {
        BgKind::Mid
    } else {
        BgKind::Light
    }
}

/// Mirrors a light background's OKLab lightness into the band just above the
/// palette background (`L' = L_bg + (1 - L)`), on top of the palette's tint, with
/// reduced chroma.
fn remap_bg(c: Rgba8, big: bool, pal: &Pal) -> Rgba8 {
    let [l, a, b] = oklab(to_f(rgb(c)));
    let keep = if big { BIG_BG_CHROMA_KEEP } else { BG_CHROMA_KEEP };
    let [bg_l, bg_a, bg_b] = pal.bg_lab;
    let out = quantize(gamut_map(bg_l + (1.0 - l), bg_a + a * keep, bg_b + b * keep));
    [out[0], out[1], out[2], c[3]]
}

fn push_decl(out: &mut String, prop: &str, c: Rgba8) {
    if !out.is_empty() {
        out.push(' ');
    }
    let _ = if c[3] == 255 {
        write!(out, "{prop}: #{:02x}{:02x}{:02x} !important;", c[0], c[1], c[2])
    } else {
        let alpha = f32::from(c[3]) / 255.0;
        write!(out, "{prop}: rgba({}, {}, {}, {alpha:.3}) !important;", c[0], c[1], c[2])
    };
}

/// Appends declarations to an existing inline style. Later declarations of the
/// same importance win, so ours (all `!important`) beat the email's own. An
/// unclosed comment is closed, and the newline ends any unclosed string, so the
/// appended declarations always parse.
fn merge_style(existing: &str, decls: &str) -> String {
    if existing.trim().is_empty() {
        return decls.to_string();
    }
    let mut out = String::with_capacity(existing.len() + decls.len() + 4);
    out.push_str(existing);
    let open = existing.rfind("/*");
    if open.is_some_and(|open| existing[open + 2..].find("*/").is_none()) {
        out.push_str("*/");
    }
    out.push_str("\n;");
    out.push_str(decls);
    out
}

// ---------------------------------------------------------------------------
// Color decisions (cached: emails reuse a handful of color pairs)

struct Pal {
    bg8: Rgb8,
    fg8: Rgb8,
    link8: Rgb8,
    bg_lab: [f32; 3],
    fg_lab: [f32; 3],
}

impl Pal {
    fn new(p: &DarkPalette) -> Self {
        Pal {
            bg8: p.bg,
            fg8: p.fg,
            link8: p.link,
            bg_lab: oklab(to_f(p.bg)),
            fg_lab: oklab(to_f(p.fg)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Op {
    MirrorText,
    EnsureText,
    EnsureTextOneWay,
    Line,
    BgBehindText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dir {
    Lighter,
    Darker,
}

impl Dir {
    fn flip(self) -> Self {
        match self {
            Dir::Lighter => Dir::Darker,
            Dir::Darker => Dir::Lighter,
        }
    }
}

struct Solver<'a> {
    pal: &'a Pal,
    cache: HashMap<(Op, Rgb8, Rgb8, Rgb8), Rgb8>,
}

impl<'a> Solver<'a> {
    fn new(pal: &'a Pal) -> Self {
        Solver {
            pal,
            cache: HashMap::new(),
        }
    }

    fn cached(&mut self, key: (Op, Rgb8, Rgb8, Rgb8), f: impl FnOnce(&Pal) -> Rgb8) -> Rgb8 {
        if let Some(&hit) = self.cache.get(&key) {
            return hit;
        }
        let out = f(self.pal);
        self.cache.insert(key, out);
        out
    }

    /// The user agent's own text and link colors: the author set no color, so
    /// assumed the light default, which the UA has already replaced.
    fn is_ua_default(&self, c: Rgba8) -> bool {
        c[3] == 255 && (near(rgb(c), self.pal.fg8) || near(rgb(c), self.pal.link8))
    }

    /// Target text color for `c`, sitting on `b_orig` originally and `b_new` now.
    fn text(&mut self, c: Rgba8, b_orig: Rgb8, b_new: Rgb8, mirror: bool) -> Rgba8 {
        let t_orig = over(c, b_orig);
        if mirror && !self.is_ua_default(c) && luminance8(t_orig) < luminance8(b_orig) {
            // Dark on light: light on dark, keeping the original contrast so the
            // text hierarchy survives, but at least AA and at most the palette's
            // own text contrast.
            let out = self.cached((Op::MirrorText, t_orig, b_orig, b_new), |pal| {
                let orig = contrast8(t_orig, b_orig);
                let cap = contrast8(pal.fg8, b_new).max(MIN_TEXT_CONTRAST);
                let target = orig.clamp(MIN_TEXT_CONTRAST, cap);
                solve(Dir::Lighter, chroma_dir(t_orig, pal), b_new, target)
            });
            return opaque(out);
        }
        let t_new = over(c, b_new);
        if contrast8(t_new, b_new) >= MIN_TEXT_CONTRAST {
            return c;
        }
        let out = self.cached((Op::EnsureText, t_new, b_new, b_new), |pal| {
            let first = solve(dir_from(t_new, b_new), chroma_dir(t_new, pal), b_new, MIN_TEXT_CONTRAST);
            if contrast8(first, b_new) >= MIN_TEXT_CONTRAST {
                return first;
            }
            let second = solve(
                dir_from(t_new, b_new).flip(),
                chroma_dir(t_new, pal),
                b_new,
                MIN_TEXT_CONTRAST,
            );
            if contrast8(second, b_new) > contrast8(first, b_new) {
                second
            } else {
                first
            }
        });
        opaque(out)
    }

    /// Text on a background that is kept (a brand color): only moves the text
    /// further in the direction it already differs from the background. Returns
    /// whether the minimum contrast was reached.
    fn text_on_kept_bg(&mut self, c: Rgba8, b_new: Rgb8) -> (Rgba8, bool) {
        let t_new = over(c, b_new);
        if contrast8(t_new, b_new) >= MIN_TEXT_CONTRAST {
            return (c, true);
        }
        let out = self.cached((Op::EnsureTextOneWay, t_new, b_new, b_new), |pal| {
            solve(dir_from(t_new, b_new), chroma_dir(t_new, pal), b_new, MIN_TEXT_CONTRAST)
        });
        let ok = contrast8(out, b_new) >= MIN_TEXT_CONTRAST;
        (if out == t_new { c } else { opaque(out) }, ok)
    }

    /// Moves a kept background along its hue, away from `text`, until the text
    /// reaches the minimum contrast. Keeps alpha.
    fn bg_behind_text(&mut self, bg: Rgba8, text: Rgb8) -> Rgba8 {
        let bg_rgb = rgb(bg);
        let out = self.cached((Op::BgBehindText, bg_rgb, text, text), |pal| {
            let dir = dir_from(bg_rgb, text);
            solve(dir, chroma_dir(bg_rgb, pal), text, MIN_TEXT_CONTRAST)
        });
        [out[0], out[1], out[2], bg[3]]
    }

    /// Target for a border/outline color: mirrored like text, keeping its
    /// original contrast (without a minimum, so subtle lines stay subtle), and
    /// keeping its alpha.
    fn line(&mut self, c: Rgba8, b_orig: Rgb8, b_new: Rgb8) -> Rgba8 {
        let line = rgb(c);
        let out = self.cached((Op::Line, line, b_orig, b_new), |pal| {
            let orig = contrast8(line, b_orig);
            let cap = contrast8(pal.fg8, b_new).clamp(1.0, MAX_BORDER_CONTRAST);
            let target = orig.clamp(1.0, cap);
            // Darker than its background originally: lighter now, and vice versa.
            let dir = dir_from(line, b_orig).flip();
            solve(dir, chroma_dir(line, pal), b_new, target)
        });
        [out[0], out[1], out[2], c[3]]
    }
}

fn opaque(c: Rgb8) -> Rgba8 {
    [c[0], c[1], c[2], 255]
}

/// The direction `c` differs from `reference` in.
fn dir_from(c: Rgb8, reference: Rgb8) -> Dir {
    if luminance8(c) >= luminance8(reference) {
        Dir::Lighter
    } else {
        Dir::Darker
    }
}

/// OKLab (a, b) to keep while changing lightness: the color's own, or the
/// palette text tint for near-neutral colors.
fn chroma_dir(c: Rgb8, pal: &Pal) -> (f32, f32) {
    let [_, a, b] = oklab(to_f(c));
    if a.hypot(b) < NEUTRAL_CHROMA {
        (pal.fg_lab[1], pal.fg_lab[2])
    } else {
        (a, b)
    }
}

/// Finds the color with OKLab chroma direction `ab`, on the `dir` side of `bg`,
/// closest in lightness to `bg` whose contrast with it is at least `target`. If
/// none reaches it, returns the extreme (white or black).
fn solve(dir: Dir, ab: (f32, f32), bg: Rgb8, target: f32) -> Rgb8 {
    let bg_lum = luminance8(bg);
    let bg_l = oklab(to_f(bg))[0];
    let make = |l: f32| quantize(gamut_map(l, ab.0, ab.1));
    let meets = |c: Rgb8| {
        let lum = luminance8(c);
        let right_side = match dir {
            Dir::Lighter => lum >= bg_lum,
            Dir::Darker => lum <= bg_lum,
        };
        right_side && contrast_lum(lum, bg_lum) >= target
    };
    let (mut near_l, mut far_l) = match dir {
        Dir::Lighter => (bg_l, 1.0),
        Dir::Darker => (bg_l, 0.0),
    };
    let far = make(far_l);
    if !meets(far) {
        return far;
    }
    if meets(make(near_l)) {
        return make(near_l);
    }
    // Invariant: `far_l` meets the target, `near_l` doesn't.
    for _ in 0..20 {
        let mid = 0.5 * (near_l + far_l);
        if meets(make(mid)) {
            far_l = mid;
        } else {
            near_l = mid;
        }
    }
    make(far_l)
}

// ---------------------------------------------------------------------------
// Color math: sRGB, WCAG contrast, OKLab (https://bottosson.github.io/posts/oklab/)

fn rgb(c: Rgba8) -> Rgb8 {
    [c[0], c[1], c[2]]
}

fn near(a: Rgb8, b: Rgb8) -> bool {
    a.iter().zip(b).all(|(&x, y)| x.abs_diff(y) <= 1)
}

fn to_rgba8(c: blitz_dom::util::Color) -> Rgba8 {
    c.components.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn to_f(c: Rgb8) -> [f32; 3] {
    c.map(|v| f32::from(v) / 255.0)
}

fn quantize(c: [f32; 3]) -> Rgb8 {
    c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Source-over compositing in sRGB, as browsers do.
fn over(top: Rgba8, bottom: Rgb8) -> Rgb8 {
    if top[3] == 255 {
        return rgb(top);
    }
    let alpha = f32::from(top[3]) / 255.0;
    let mut out = [0u8; 3];
    for i in 0..3 {
        let v = f32::from(top[i]) * alpha + f32::from(bottom[i]) * (1.0 - alpha);
        out[i] = v.round().clamp(0.0, 255.0) as u8;
    }
    out
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// WCAG relative luminance.
fn luminance8(c: Rgb8) -> f32 {
    let [r, g, b] = to_f(c).map(to_linear);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast_lum(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// WCAG contrast ratio.
fn contrast8(a: Rgb8, b: Rgb8) -> f32 {
    contrast_lum(luminance8(a), luminance8(b))
}

fn oklab(c: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = c.map(to_linear);
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// OKLab to (possibly out-of-gamut) sRGB.
fn oklab_to_srgb(lab: [f32; 3]) -> [f32; 3] {
    let [l, a, b] = lab;
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let linear = [
        4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_,
        -1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_,
        -0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_,
    ];
    linear.map(|c| c.signum() * from_linear(c.abs()))
}

/// OKLab to sRGB, reducing chroma (keeping lightness and hue) until in gamut.
fn gamut_map(l: f32, a: f32, b: f32) -> [f32; 3] {
    const EPS: f32 = 1e-4;
    let in_gamut = |c: &[f32; 3]| c.iter().all(|v| (-EPS..=1.0 + EPS).contains(v));
    let l = l.clamp(0.0, 1.0);
    let at = |scale: f32| oklab_to_srgb([l, a * scale, b * scale]);
    let full = at(1.0);
    if in_gamut(&full) {
        return full.map(|v| v.clamp(0.0, 1.0));
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        if in_gamut(&at(mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(lo).map(|v| v.clamp(0.0, 1.0))
}

// ---------------------------------------------------------------------------
// declares_dark_support helpers (inputs are already ASCII-lowercased)

fn is_ws(c: char) -> bool {
    c.is_ascii_whitespace()
}

fn meta_declares_dark(s: &str) -> bool {
    s.match_indices("<meta").any(|(i, _)| {
        let tag = &s[i + 5..];
        if !tag.starts_with(|c: char| is_ws(c) || c == '/') {
            return false;
        }
        let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
        matches!(
            attr_value(tag, "name"),
            Some("color-scheme" | "supported-color-schemes")
        ) && attr_value(tag, "content").is_some_and(|v| v.contains("dark"))
    })
}

/// The value of attribute `name` in the inside of a start tag, tolerating odd
/// whitespace and any (or no) quoting.
fn attr_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    for (i, _) in tag.match_indices(name) {
        if i > 0 && !matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'"' | b'\'' | b'/')
        {
            continue;
        }
        let rest = tag[i + name.len()..].trim_start_matches(is_ws);
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start_matches(is_ws);
        let value = if let Some(quoted) = rest.strip_prefix(['"', '\'']) {
            let quote = rest.as_bytes()[0] as char;
            &quoted[..quoted.find(quote).unwrap_or(quoted.len())]
        } else {
            let end = rest.find(is_ws).unwrap_or(rest.len());
            rest[..end].trim_end_matches('/')
        };
        return Some(value.trim());
    }
    None
}

fn css_color_scheme_declares_dark(s: &str) -> bool {
    const PROP: &str = "color-scheme";
    let bytes = s.as_bytes();
    s.match_indices(PROP).any(|(i, _)| {
        // Not `prefers-color-scheme`, `supported-color-schemes` or `--color-scheme`.
        if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'-' | b'_')) {
            return false;
        }
        let rest = s[i + PROP.len()..].trim_start_matches(is_ws);
        let Some(value) = rest.strip_prefix(':') else {
            return false;
        };
        let end = value.find([';', '}', '"', '\'', '<', '>']).unwrap_or(value.len());
        value[..end].contains("dark") && applies_to_root(s, i)
    })
}

/// Whether the declaration at `pos` is in a rule for `:root`/`html`/`body`, or in
/// the inline style of an `<html>` or `<body>` tag.
fn applies_to_root(s: &str, pos: usize) -> bool {
    let before = &s[..pos];
    let open = before.rfind('{');
    let tag_start = before.rfind('<');
    match (open, tag_start) {
        (Some(open), tag_start) if tag_start.is_none_or(|t| t < open) => {
            let selector_start = before[..open]
                .rfind(['{', '}', '>', ';'])
                .map_or(0, |p| p + 1);
            selector_targets_root(&before[selector_start..open])
        }
        (_, Some(t)) => {
            let tag = &s[t + 1..];
            let end = tag
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(tag.len());
            matches!(&tag[..end], "html" | "body")
        }
        _ => false,
    }
}

fn selector_targets_root(selector: &str) -> bool {
    selector.contains(":root") || has_word(selector, "html") || has_word(selector, "body")
}

/// `word` as a type selector: not part of a longer name, class or id.
fn has_word(s: &str, word: &str) -> bool {
    let bytes = s.as_bytes();
    let is_name = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    s.match_indices(word).any(|(i, _)| {
        let end = i + word.len();
        let ok_before = i == 0 || !(is_name(bytes[i - 1]) || matches!(bytes[i - 1], b'.' | b'#'));
        let ok_after = end == bytes.len() || !is_name(bytes[end]);
        ok_before && ok_after
    })
}

fn has_prefers_dark_query(s: &str) -> bool {
    const FEATURE: &str = "prefers-color-scheme";
    s.match_indices(FEATURE).any(|(i, _)| {
        s[i + FEATURE.len()..]
            .trim_start_matches(is_ws)
            .strip_prefix(':')
            .is_some_and(|value| value.trim_start_matches(is_ws).starts_with("dark"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::{DocumentConfig, UserAgentStylesheet};
    use blitz_html::HtmlDocument;
    use blitz_traits::shell::{ColorScheme, Viewport};

    const PALETTE: DarkPalette = DarkPalette {
        bg: [0x11, 0x12, 0x14],
        fg: [0xec, 0xeb, 0xe7],
        link: [0xff, 0x5b, 0x37],
    };

    /// Mirrors the app's dark email UA stylesheet. (`a[href]` is needed to beat
    /// the default sheet's `a[href] { color: rgb(0, 0, 238) }`.)
    const UA_CSS: &str = r#"
        html, body {
            margin: 0;
            padding: 12px 16px;
            background-color: #111214;
            color: #ecebe7;
            font-family: sans-serif;
            font-size: 14px;
            line-height: 1.5;
            overflow-wrap: break-word;
        }
        img { max-width: 100%; height: auto; }
        a, a[href] { color: #ff5b37; }
        table { border-collapse: collapse; }
    "#;

    fn load(html: &str) -> HtmlDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(720, 480, 1.0, ColorScheme::Dark)),
            ua_stylesheets: vec![
                UserAgentStylesheet::default_sheet(),
                UserAgentStylesheet::parse(UA_CSS),
            ],
            ..Default::default()
        };
        let mut doc = HtmlDocument::from_html(html, config);
        doc.handle_messages();
        doc.resolve(0.0);
        doc
    }

    /// Loads, adapts (as the worker does, with the email's detected dark
    /// support) and re-resolves; returns the doc and adapt_for_dark's result.
    fn adapted(html: &str) -> (HtmlDocument, bool) {
        let mut doc = load(html);
        let changed = adapt_for_dark(&mut doc, &PALETTE, dark_support(html));
        if changed {
            doc.resolve(0.0);
        }
        (doc, changed)
    }

    fn node_id(doc: &BaseDocument, id: &str) -> NodeId {
        doc.get_element_by_id(id)
            .unwrap_or_else(|| panic!("no element #{id}"))
    }

    /// Computed (background-color, color) of the element with `id`.
    fn colors(doc: &BaseDocument, id: &str) -> (Rgba8, Rgba8) {
        colors_of(doc, node_id(doc, id))
    }

    fn colors_of(doc: &BaseDocument, node: NodeId) -> (Rgba8, Rgba8) {
        let node = doc.get_node(node).unwrap();
        let style = node.primary_styles().expect("styled");
        let current = style.clone_color();
        let bg = style
            .get_background()
            .background_color
            .resolve_to_absolute(&current)
            .as_color_color();
        // The text color as painted: the fill color when one is set.
        let text = style
            .get_inherited_text()
            ._webkit_text_fill_color
            .resolve_to_absolute(&current)
            .as_color_color();
        (to_rgba8(bg), to_rgba8(text))
    }

    /// Nearest ancestor-or-self opaque background, else the palette background.
    fn effective_bg(doc: &BaseDocument, id: &str) -> Rgb8 {
        let mut node = Some(node_id(doc, id));
        while let Some(n) = node {
            if doc.get_node(n).unwrap().is_element() {
                let (bg, _) = colors_of(doc, n);
                if bg[3] == 255 {
                    return rgb(bg);
                }
            }
            node = doc.get_node(n).unwrap().parent;
        }
        PALETTE.bg
    }

    /// Independent WCAG 2 contrast ratio.
    fn wcag(a: Rgb8, b: Rgb8) -> f64 {
        fn lum(c: Rgb8) -> f64 {
            let ch = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
        }
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn assert_legible(doc: &BaseDocument, id: &str) {
        let (_, color) = colors(doc, id);
        let bg = effective_bg(doc, id);
        let ratio = wcag(rgb(color), bg);
        assert!(
            ratio >= 4.5,
            "#{id}: text {:?} on {:?} has contrast {ratio:.2}",
            rgb(color),
            bg
        );
    }

    fn lightness(c: Rgba8) -> f32 {
        oklab(to_f(rgb(c)))[0]
    }

    fn hue_degrees(c: Rgba8) -> f32 {
        let [_, a, b] = oklab(to_f(rgb(c)));
        b.atan2(a).to_degrees()
    }

    fn hue_distance(x: f32, y: f32) -> f32 {
        let d = (x - y).rem_euclid(360.0);
        d.min(360.0 - d)
    }

    #[test]
    fn white_body_black_text() {
        let (doc, changed) = adapted(
            r#"<html><body id="body" style="background:#ffffff;color:#000000">
                <p id="p">Hello there, this is an email.</p>
            </body></html>"#,
        );
        assert!(changed);
        let (body_bg, _) = colors(&doc, "body");
        assert!(lightness(body_bg) < 0.25, "body bg {body_bg:?} should be dark");
        assert!(near(rgb(body_bg), PALETTE.bg), "white maps to the palette bg, got {body_bg:?}");
        let (_, p_color) = colors(&doc, "p");
        assert!(lightness(p_color) > 0.8, "text {p_color:?} should be light");
        assert_legible(&doc, "p");
    }

    #[test]
    fn centered_table_on_grey_body() {
        let (doc, changed) = adapted(
            r##"<html><body id="body" style="background-color:#f4f4f4">
                <table id="table" width="600" align="center" bgcolor="#ffffff">
                  <tr><td id="cell" style="color:#333333;padding:20px">Welcome to the newsletter</td></tr>
                  <tr><td id="muted" style="color:#999999">Unsubscribe</td></tr>
                </table>
            </body></html>"##,
        );
        assert!(changed);
        let (body_bg, _) = colors(&doc, "body");
        let (table_bg, _) = colors(&doc, "table");
        assert!(lightness(body_bg) < 0.3, "body {body_bg:?}");
        assert!(lightness(table_bg) < 0.3, "table {table_bg:?}");
        // Layering survives, mirrored: the lighter card becomes the darker layer.
        assert!(lightness(body_bg) > lightness(table_bg));
        assert_legible(&doc, "cell");
        assert_legible(&doc, "muted");
        // Hierarchy survives: muted text stays dimmer than body text.
        let (_, cell) = colors(&doc, "cell");
        let (_, muted) = colors(&doc, "muted");
        assert!(lightness(cell) > lightness(muted));
    }

    #[test]
    fn important_stylesheet_rules_are_overridden() {
        let (doc, changed) = adapted(
            r#"<html><head><style>
                .card { background-color: #fafafa !important; color: #111111 !important; }
                #card { border: 1px solid #dddddd !important; }
            </style></head><body>
                <div class="card" id="card">Important card</div>
            </body></html>"#,
        );
        assert!(changed);
        let (bg, color) = colors(&doc, "card");
        assert!(lightness(bg) < 0.3, "card bg {bg:?} should be dark despite !important");
        assert!(lightness(color) > 0.7, "card text {color:?} should be light despite !important");
        assert_legible(&doc, "card");
    }

    #[test]
    fn inline_style_colors() {
        let (doc, changed) = adapted(
            r#"<html><body style="background:#ffffff">
                <div id="note" style="background:#fff4cc;color:#5c3c00 !important;border-bottom:2px solid #e0c060">
                  Heads up: <span id="span" style="color:#666666">your order shipped</span>
                </div>
            </body></html>"#,
        );
        assert!(changed);
        let (bg, _) = colors(&doc, "note");
        assert!(lightness(bg) < 0.35, "note bg {bg:?}");
        // The pastel keeps a warm hue (yellow is around 90-110 degrees in OKLCH).
        assert!(hue_distance(hue_degrees(bg), 100.0) < 45.0, "hue of {bg:?}");
        assert_legible(&doc, "note");
        assert_legible(&doc, "span");
    }

    #[test]
    fn link_color_keeps_hue_and_is_legible() {
        let (doc, changed) = adapted(
            r##"<html><body style="background:#ffffff;color:#222222">
                <p>Read <a id="link" href="#" style="color:#1a0dab">the full story</a> online.</p>
                <p><a id="default" href="#">default link</a></p>
            </body></html>"##,
        );
        assert!(changed);
        let (_, link) = colors(&doc, "link");
        assert!(hue_distance(hue_degrees(link), hue_degrees([0x1a, 0x0d, 0xab, 255])) < 15.0);
        assert_legible(&doc, "link");
        // The UA's own link color stays as it is.
        let (_, default) = colors(&doc, "default");
        assert_eq!(rgb(default), PALETTE.link);
    }

    #[test]
    fn saturated_cta_button() {
        let (doc, changed) = adapted(
            r##"<html><body style="background:#ffffff;color:#000000">
                <table><tr>
                  <td id="btn" bgcolor="#0b5cff" style="padding:12px 24px">
                    <a id="cta" href="#" style="color:#ffffff;text-decoration:none">Shop now</a>
                  </td>
                  <td id="btn2" style="background-color:#ff6600;padding:12px 24px">
                    <a id="cta2" href="#" style="color:#ffffff">Act fast</a>
                  </td>
                </tr></table>
            </body></html>"##,
        );
        assert!(changed);
        // A legible brand button is kept as is.
        let (btn, _) = colors(&doc, "btn");
        assert_eq!(rgb(btn), [0x0b, 0x5c, 0xff]);
        let (_, cta) = colors(&doc, "cta");
        assert_eq!(rgb(cta), [0xff, 0xff, 0xff]);
        assert_legible(&doc, "cta");
        // A low-contrast one keeps its hue and white text but darkens enough.
        let (btn2, _) = colors(&doc, "btn2");
        assert!(hue_distance(hue_degrees(btn2), hue_degrees([0xff, 0x66, 0x00, 255])) < 10.0);
        let (_, cta2) = colors(&doc, "cta2");
        assert_eq!(rgb(cta2), [0xff, 0xff, 0xff]);
        assert_legible(&doc, "cta2");
    }

    #[test]
    fn background_image_is_untouched() {
        let (doc, changed) = adapted(
            r#"<html><body style="background:#ffffff;color:#111111">
                <p id="p">Regular text</p>
                <div id="hero" style="background-image:url(https://example.invalid/hero.png);background-color:#ffffff;color:#000000">
                  Hero text <span id="inner">on the image</span>
                </div>
                <div id="grad" style="background:linear-gradient(#ffffff,#eeeeee)">
                  <span id="gradtext">Gradient</span>
                </div>
            </body></html>"#,
        );
        assert!(changed);
        assert_legible(&doc, "p");
        let (hero_bg, hero_color) = colors(&doc, "hero");
        assert_eq!(hero_bg, [255, 255, 255, 255]);
        assert_eq!(hero_color, [0, 0, 0, 255]);
        let (_, inner) = colors(&doc, "inner");
        assert_eq!(inner, [0, 0, 0, 255]);
        // Text on a gradient keeps the inherited original color.
        let (_, grad_text) = colors(&doc, "gradtext");
        assert_eq!(grad_text, [0x11, 0x11, 0x11, 255]);
    }

    #[test]
    fn already_dark_email_is_unchanged() {
        let html = r#"<html><body id="body" style="background:#121212;color:#e0e0e0">
                <table id="t" width="600" style="background:#1e1e1e"><tr>
                  <td id="cell" style="color:#ffffff">Dark newsletter</td></tr>
                  <tr><td><div id="card" style="background:#ffffff;color:#000;width:100px">small</div></td></tr>
                </table>
            </body></html>"#;
        let before = load(html);
        let (doc, changed) = adapted(html);
        assert!(!changed);
        for id in ["body", "t", "cell", "card"] {
            assert_eq!(colors(&doc, id), colors(&before, id), "#{id} changed");
        }
    }

    #[test]
    fn dark_text_on_uncolored_canvas() {
        // No backgrounds at all: the author assumed a white canvas.
        let (doc, changed) = adapted(
            r#"<html><body><p id="p" style="color:#222222">Plain text</p><p id="plain">no color</p></body></html>"#,
        );
        assert!(changed);
        assert_legible(&doc, "p");
        let (_, plain) = colors(&doc, "plain");
        assert_eq!(rgb(plain), PALETTE.fg);
    }

    #[test]
    fn plain_default_email_is_not_modified() {
        let (_, changed) = adapted(r#"<html><body><p>Just text</p></body></html>"#);
        assert!(!changed);
    }

    #[test]
    fn borders_soften_and_keep_alpha() {
        let (doc, changed) = adapted(
            r#"<html><body style="background:#ffffff">
                <div id="sep" style="border-bottom:1px solid #e5e5e5">A</div>
                <div id="alpha" style="border-top:1px solid rgba(0,0,0,0.5)">B</div>
            </body></html>"#,
        );
        assert!(changed);
        let node = doc.get_node(node_id(&doc, "sep")).unwrap();
        let style = node.primary_styles().unwrap();
        let current = style.clone_color();
        let sep = to_rgba8(
            style
                .get_border()
                .border_bottom_color
                .resolve_to_absolute(&current)
                .as_color_color(),
        );
        // A subtle separator stays subtle: slightly lighter than the dark bg.
        let bg = effective_bg(&doc, "sep");
        let ratio = wcag(rgb(sep), bg);
        assert!(luminance8(rgb(sep)) > luminance8(bg));
        assert!((1.05..2.0).contains(&ratio), "separator contrast {ratio:.2}");

        let node = doc.get_node(node_id(&doc, "alpha")).unwrap();
        let style = node.primary_styles().unwrap();
        let current = style.clone_color();
        let top = to_rgba8(
            style
                .get_border()
                .border_top_color
                .resolve_to_absolute(&current)
                .as_color_color(),
        );
        assert_eq!(top[3], 128);
        assert!(lightness(top) > 0.5, "border {top:?} should now be light");
    }

    #[test]
    fn svg_is_left_alone() {
        let (doc, changed) = adapted(
            r##"<html><body style="background:#ffffff;color:#000">
                <p>Text</p>
                <svg width="10" height="10"><rect id="rect" width="10" height="10" style="color:#000000" fill="#000"/></svg>
            </body></html>"##,
        );
        assert!(changed);
        let rect = doc.get_node(node_id(&doc, "rect")).unwrap();
        assert_eq!(rect.attr(local_name!("style")), Some("color:#000000"));
    }

    #[test]
    fn merge_style_handles_broken_inline_css() {
        assert_eq!(merge_style("", "color: #fff !important;"), "color: #fff !important;");
        assert_eq!(
            merge_style("color:red", "color: #fff !important;"),
            "color:red\n;color: #fff !important;"
        );
        assert_eq!(
            merge_style("color:red /* oops", "x: y;"),
            "color:red /* oops*/\n;x: y;"
        );
    }

    #[test]
    fn debug_is_none_reads_css_serialization() {
        assert!(debug_is_none(&DebugAs("none")));
        assert!(!debug_is_none(&DebugAs("none-ish")));
        assert!(!debug_is_none(&DebugAs("url(\"x\")")));

        struct DebugAs(&'static str);
        impl fmt::Debug for DebugAs {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.0)
            }
        }
    }

    #[test]
    fn oklab_round_trips() {
        for c in [[255, 255, 255], [0, 0, 0], [0x1a, 0x0d, 0xab], [0xff, 0x66, 0x00]] {
            let back = quantize(oklab_to_srgb(oklab(to_f(c))));
            assert!(near(back, c), "{c:?} -> {back:?}");
        }
        let white = oklab([1.0, 1.0, 1.0]);
        assert!((white[0] - 1.0).abs() < 1e-3 && white[1].abs() < 1e-3 && white[2].abs() < 1e-3);
    }

    #[test]
    fn partial_dark_media_query_is_adapted() {
        // A light template whose only dark rule recolors the footer (for clients
        // that invert the rest), via `-webkit-text-fill-color` too, which text
        // paints with and the span inherits. Its body text has no color, so
        // without adaptation the theme's light text sat on the white card.
        let html = r##"<html><head><style>
                @media (prefers-color-scheme: dark) {
                  .muted { color: #283943 !important; -webkit-text-fill-color: #283943 !important; }
                }
            </style></head><body>
            <table id="page" width="100%" style="background-color:#f1f1f1"><tr><td>
              <table id="card" width="100%" style="background-color:#fff"><tr>
                <td style="font-size:14px">
                  <p id="p">Hi, a new build is available.</p>
                  <p>Learn <a id="link" href="#" style="color:#385898">how to switch</a>.</p>
                </td></tr>
                <tr><td style="color:#000000">
                  <a id="footer" class="muted" href="#" style="color:#5B5B5B">Privacy Policy</a>
                </td></tr>
                <tr><td id="legal" class="muted" style="color:#5B5B5B">
                  © 2026 Example, <span id="legal-span">1 Example Way</span>
                </td></tr>
              </table>
            </td></tr></table>
            </body></html>"##;
        assert_eq!(dark_support(html), DarkSupport::MediaQuery);
        let before = load(html);
        assert!(
            wcag(rgb(colors(&before, "p").1), [255; 3]) < 1.5,
            "fixture: invisible as-is"
        );
        assert_eq!(
            rgb(colors(&before, "legal-span").1),
            [0x28, 0x39, 0x43],
            "fixture: fill"
        );

        let (doc, changed) = adapted(html);
        assert!(changed);
        let (card, _) = colors(&doc, "card");
        assert!(lightness(card) < 0.3, "card {card:?} should be dark");
        for id in ["p", "link", "footer", "legal", "legal-span"] {
            assert_legible(&doc, id);
        }
    }

    #[test]
    fn dark_media_query_design_is_left_alone() {
        // Dark rules that repaint the backgrounds.
        let html = r#"<html><head><style>
                .bg { background-color: #ffffff; } .t { color: #222222; }
                @media (prefers-color-scheme: dark) {
                  .bg { background-color: #1b1b1b !important; } .t { color: #f0f0f0 !important; }
                }
            </style></head><body>
              <table id="bg" class="bg" width="100%"><tr><td id="t" class="t">Dark aware</td></tr></table>
            </body></html>"#;
        let before = load(html);
        let (doc, changed) = adapted(html);
        assert!(!changed);
        for id in ["bg", "t"] {
            assert_eq!(colors(&doc, id), colors(&before, id), "#{id} changed");
        }

        // Dark rules that only lighten the text, relying on the dark canvas: the
        // light text must not be mirrored as if it sat on white.
        let html = r#"<html><head><style>
                .t { color: #222222; }
                @media (prefers-color-scheme: dark) { .t { color: #eeeeee !important; } }
            </style></head><body><p id="t" class="t">On the canvas</p></body></html>"#;
        let (doc, changed) = adapted(html);
        assert!(!changed);
        assert_eq!(rgb(colors(&doc, "t").1), [0xee, 0xee, 0xee]);
    }

    #[test]
    fn declared_color_scheme_is_left_alone() {
        let html = r#"<html><head><meta name="color-scheme" content="light dark"></head>
            <body style="background:#ffffff;color:#111111"><p id="p">Hello</p></body></html>"#;
        let before = load(html);
        let (doc, changed) = adapted(html);
        assert!(!changed);
        assert_eq!(colors(&doc, "p"), colors(&before, "p"));
    }

    #[test]
    fn dark_support_meta() {
        let scheme = |html| dark_support(html) == DarkSupport::ColorScheme;
        assert!(scheme(
            r#"<head><meta name="color-scheme" content="light dark"></head>"#
        ));
        assert!(scheme(
            "<META  Name = 'supported-color-schemes'\n content='light   DARK' />"
        ));
        assert!(scheme(r#"<meta content=dark name=color-scheme>"#));
        assert!(!scheme(r#"<meta name="color-scheme" content="light">"#));
        assert!(!scheme(
            r#"<meta name="description" content="dark chocolate">"#
        ));
    }

    #[test]
    fn dark_support_color_scheme_css() {
        let scheme = |html| dark_support(html) == DarkSupport::ColorScheme;
        assert!(scheme(
            "<style>:root { color-scheme: light dark; supported-color-schemes: light dark; }</style>"
        ));
        assert!(scheme("<style>body{COLOR-SCHEME :dark}</style>"));
        assert!(scheme(
            "<style>p{} html > body { color-scheme: only dark }</style>"
        ));
        assert!(scheme(r#"<html style="color-scheme: light dark">"#));
        assert!(!scheme("<style>.panel { color-scheme: dark }</style>"));
        assert!(!scheme("<style>.body { color-scheme: dark }</style>"));
        assert!(!scheme("<style>:root { color-scheme: light }</style>"));
        assert!(!scheme("<style>:root { --color-scheme: dark }</style>"));
        assert!(!scheme(r#"<div style="color-scheme: dark">"#));
    }

    #[test]
    fn dark_support_media_query() {
        let query = |html| dark_support(html) == DarkSupport::MediaQuery;
        assert!(query(
            "<style>@media (prefers-color-scheme: dark) { .x { color: #fff } }</style>"
        ));
        assert!(query(
            "<style>@MEDIA (PREFERS-COLOR-SCHEME :\n DARK){}</style>"
        ));
        assert!(query(
            r#"<link rel="stylesheet" media="(prefers-color-scheme:dark)" href="d.css">"#
        ));
        // A declared color scheme wins over media queries.
        assert_eq!(
            dark_support(
                r#"<meta name="color-scheme" content="light dark">
                <style>@media (prefers-color-scheme: dark) { .x { color: #fff } }</style>"#
            ),
            DarkSupport::ColorScheme
        );
        assert_eq!(
            dark_support(
                "<style>@media (prefers-color-scheme: light) { .x { color: #000 } }</style>"
            ),
            DarkSupport::None
        );
        assert_eq!(
            dark_support(
                "<html><body style='background:#fff'><p>dark roast coffee</p></body></html>"
            ),
            DarkSupport::None
        );
    }
}
