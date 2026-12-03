//! An [`anyrender::PaintScene`] that draws into a krilla PDF page, so Blitz
//! paints straight into vector PDF: paths stay paths, text stays text (with
//! embedded, subset fonts) and images are embedded once per document.
//!
//! PDF has no blur, masks drawn after their content, or Porter-Duff
//! compositing, so those degrade: blurred box shadows become a few stepped
//! layers, blurred layers (text shadows, `filter: blur()`) are left out, and
//! CSS masks are ignored.

use anyrender::{
    AntiAliasing, BoxShadowKind, Filter, Glyph, MaskMode, NonUniformRoundedRect, NormalizedCoord,
    Paint, PaintRef, PaintScene, RenderContext,
};
use krilla::color::rgb;
use krilla::geom::{Path, PathBuilder, Point, Size, Transform};
use krilla::image::{BitsPerComponent, CustomImage, Image, ImageColorspace};
use krilla::num::NormalizedF32;
use krilla::paint::{
    Fill as PdfFill, FillRule, LineCap, LineJoin, LinearGradient, RadialGradient, SpreadMethod,
    Stop, Stroke as PdfStroke, StrokeDash, SweepGradient,
};
use krilla::surface::Surface;
use krilla::text::{Font, GlyphId, KrillaGlyph, Tag};
use kurbo::{Affine, PathEl, Shape, Stroke, Vec2};
use peniko::color::Srgb;
use peniko::{
    BlendMode, Color, Compose, Extend, FontData, Gradient, GradientKind, ImageAlphaType,
    ImageBrushRef, ImageFormat, Mix, StyleRef,
};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Curves are flattened to this tolerance (in user space) only where kurbo
/// must approximate (circles, ellipses); Béziers pass through as they are.
const TOLERANCE: f64 = 0.05;
/// Images are embedded at no more than this many pixels per inch of their
/// printed size.
const MAX_IMAGE_DPI: f64 = 300.0;
/// A repeated background image is drawn at most this many times.
const MAX_TILES: usize = 400;

/// Fonts, images and character maps shared by every page of one document.
#[derive(Default)]
pub(crate) struct Resources {
    fonts: HashMap<FontKey, Option<Font>>,
    /// Glyph → text, per font file and index, for text extraction.
    chars: HashMap<(u64, u32), Arc<HashMap<u32, String>>>,
    images: HashMap<(u64, u32, u32), Option<Image>>,
}

#[derive(Hash, PartialEq, Eq)]
struct FontKey {
    blob: u64,
    index: u32,
    coords: Vec<NormalizedCoord>,
}

impl Resources {
    fn font(&mut self, font: &FontData, coords: &[NormalizedCoord]) -> Option<Font> {
        let key = FontKey {
            blob: font.data.id(),
            index: font.index,
            coords: coords.to_vec(),
        };
        self.fonts
            .entry(key)
            .or_insert_with(|| {
                let data: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(font.data.clone());
                let variations = user_coords(font.data.data(), font.index, coords);
                if variations.is_empty() {
                    Font::new(data.into(), font.index)
                } else {
                    Font::new_variable(data.into(), font.index, &variations)
                }
            })
            .clone()
    }

    fn chars(&mut self, font: &FontData) -> Arc<HashMap<u32, String>> {
        self.chars
            .entry((font.data.id(), font.index))
            .or_insert_with(|| Arc::new(glyph_text(font.data.data(), font.index)))
            .clone()
    }

    /// The image as embedded for a target size of `max_w` × `max_h` pixels
    /// (it is downscaled to fit, never enlarged).
    fn image(&mut self, brush: &ImageBrushRef, max_w: u32, max_h: u32) -> Option<Image> {
        let data = brush.image;
        let (w, h) = (data.width, data.height);
        if w == 0 || h == 0 {
            return None;
        }
        // Scale down by whole steps of the larger ratio so near sizes share an entry.
        let ratio = (w as f64 / max_w.max(1) as f64).max(h as f64 / max_h.max(1) as f64);
        let (tw, th) = if ratio > 1.0 {
            let step = ratio.ceil();
            (
                ((w as f64 / step).round() as u32).max(1),
                ((h as f64 / step).round() as u32).max(1),
            )
        } else {
            (w, h)
        };
        self.images
            .entry((data.data.id(), tw, th))
            .or_insert_with(|| raster_image(brush, tw, th))
            .clone()
    }
}

/// What one `push_*_layer` call did, for the matching `pop_layer`.
enum Layer {
    /// This many krilla pushes to pop.
    Pushed(usize),
    /// The layer's content is not drawn (a blur or a mask).
    Skipped,
}

pub(crate) struct PdfScene<'a, 'b> {
    surface: &'a mut Surface<'b>,
    resources: &'a mut Resources,
    layers: Vec<Layer>,
    skipping: usize,
    /// Device pixels per user-space unit at the page's base transform, for
    /// choosing image resolutions.
    pixels_per_unit: f64,
}

impl<'a, 'b> PdfScene<'a, 'b> {
    /// `units_per_inch` is how many user-space units (CSS pixels, at the
    /// page's transform) make an inch on paper.
    pub(crate) fn new(
        surface: &'a mut Surface<'b>,
        resources: &'a mut Resources,
        units_per_inch: f64,
    ) -> Self {
        Self {
            surface,
            resources,
            layers: Vec::new(),
            skipping: 0,
            pixels_per_unit: MAX_IMAGE_DPI / units_per_inch,
        }
    }

    /// Pops whatever layers painting left open.
    pub(crate) fn finish(mut self) {
        while !self.layers.is_empty() {
            self.pop_layer();
        }
    }

    fn skipping(&self) -> bool {
        self.skipping > 0
    }

    fn push_skipped(&mut self) {
        self.skipping += 1;
        self.layers.push(Layer::Skipped);
    }

    /// Clips to `shape` (in `transform`'s space). Returns `false`, pushing
    /// nothing, when the shape is empty.
    fn push_clip(&mut self, fill: peniko::Fill, transform: Affine, shape: &impl Shape) -> bool {
        let Some(path) = to_path(shape, transform) else {
            return false;
        };
        self.surface.push_clip_path(&path, &fill_rule(fill));
        true
    }

    fn fill_with(
        &mut self,
        rule: FillRule,
        transform: Affine,
        brush: PaintRef<'_>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        match brush {
            Paint::Solid(color) => {
                if color.components[3] <= 0.0 {
                    return;
                }
                let Some(path) = to_path(shape, transform) else {
                    return;
                };
                let (paint, opacity) = solid(color);
                self.surface.set_stroke(None);
                self.surface.set_fill(Some(PdfFill {
                    paint: paint.into(),
                    opacity,
                    rule,
                }));
                self.surface.draw_path(&path);
            }
            Paint::Gradient(gradient) => {
                let Some(path) = to_path(shape, Affine::IDENTITY) else {
                    return;
                };
                let Some(paint) = gradient_paint(gradient, brush_transform) else {
                    return;
                };
                self.surface.push_transform(&to_transform(transform));
                self.surface.set_stroke(None);
                self.surface.set_fill(Some(PdfFill {
                    paint,
                    opacity: NormalizedF32::ONE,
                    rule,
                }));
                self.surface.draw_path(&path);
                self.surface.pop();
            }
            Paint::Image(image) => {
                self.draw_image_brush(rule, transform, image, brush_transform, shape)
            }
            // Renderer-specific resources and patterns don't exist here.
            Paint::Resource(_) | Paint::Custom(_) | Paint::Pattern(_) => {}
        }
    }

    fn draw_image_brush(
        &mut self,
        rule: FillRule,
        transform: Affine,
        brush: ImageBrushRef<'_>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        let (w, h) = (brush.image.width as f64, brush.image.height as f64);
        let alpha = brush.sampler.alpha;
        if w <= 0.0 || h <= 0.0 || alpha <= 0.0 {
            return;
        }
        let Some(clip) = to_path(shape, Affine::IDENTITY) else {
            return;
        };
        let brush_transform = brush_transform.unwrap_or(Affine::IDENTITY);
        // Printed size of one image pixel, to pick the embedded resolution.
        let full = transform * brush_transform;
        let unit_x = full.as_coeffs()[0].hypot(full.as_coeffs()[1]);
        let unit_y = full.as_coeffs()[2].hypot(full.as_coeffs()[3]);
        let max_w = (w * unit_x * self.pixels_per_unit)
            .ceil()
            .clamp(1.0, 16384.0) as u32;
        let max_h = (h * unit_y * self.pixels_per_unit)
            .ceil()
            .clamp(1.0, 16384.0) as u32;
        let Some(image) = self.resources.image(&brush, max_w, max_h) else {
            return;
        };

        // The tiles that can show inside the shape, in image space.
        let Some(inverse) = invertible(brush_transform) else {
            return;
        };
        let area = (inverse * shape.bounding_box().to_path(TOLERANCE)).bounding_box();
        let span = |extend: Extend, lo: f64, hi: f64, size: f64| match extend {
            Extend::Pad => (0i64, 0i64),
            Extend::Repeat | Extend::Reflect => {
                ((lo / size).floor() as i64, (hi / size).ceil() as i64 - 1)
            }
        };
        let (x0, x1) = span(brush.sampler.x_extend, area.x0, area.x1, w);
        let (y0, y1) = span(brush.sampler.y_extend, area.y0, area.y1, h);
        let count = (x1 - x0 + 1).max(0) as usize * (y1 - y0 + 1).max(0) as usize;
        let (x1, y1) = if count > MAX_TILES {
            (x0, y0)
        } else {
            (x1, y1)
        };

        self.surface.push_transform(&to_transform(transform));
        self.surface.push_clip_path(&clip, &rule);
        let faded = alpha < 1.0;
        if faded {
            self.surface.push_opacity(normalized(alpha));
        }
        self.surface.push_transform(&to_transform(brush_transform));
        let size = Size::from_wh(w as f32, h as f32);
        for ty in y0..=y1 {
            for tx in x0..=x1 {
                let Some(size) = size else { continue };
                let mut tile = Affine::translate((tx as f64 * w, ty as f64 * h));
                // Reflected tiles alternate their direction.
                if brush.sampler.x_extend == Extend::Reflect && tx.rem_euclid(2) == 1 {
                    tile *= Affine::new([-1.0, 0.0, 0.0, 1.0, w, 0.0]);
                }
                if brush.sampler.y_extend == Extend::Reflect && ty.rem_euclid(2) == 1 {
                    tile *= Affine::new([1.0, 0.0, 0.0, -1.0, 0.0, h]);
                }
                self.surface.push_transform(&to_transform(tile));
                self.surface.draw_image(image.clone(), size);
                self.surface.pop();
            }
        }
        self.surface.pop();
        if faded {
            self.surface.pop();
        }
        self.surface.pop();
        self.surface.pop();
    }
}

impl RenderContext for PdfScene<'_, '_> {}

impl PaintScene for PdfScene<'_, '_> {
    fn reset(&mut self) {}

    fn push_layer(
        &mut self,
        fill: peniko::Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        _backdrop_filter: Option<Arc<Filter>>,
    ) {
        // A blurred layer is a shadow or a deliberately soft effect; drawn
        // sharp it would look like doubled content, so it is left out.
        if self.skipping() || alpha <= 0.0 || filter.as_deref().is_some_and(blurs) {
            self.push_skipped();
            return;
        }
        if !self.push_clip(fill, transform, clip) {
            self.push_skipped();
            return;
        }
        let mut pushed = 1;
        let blend = blend.into();
        if blend.compose == Compose::SrcOver
            && let Some(mode) = blend_mode(blend.mix)
        {
            self.surface.push_blend_mode(mode);
            pushed += 1;
        }
        if alpha < 0.999 {
            self.surface.push_opacity(normalized(alpha));
            pushed += 1;
        }
        self.layers.push(Layer::Pushed(pushed));
    }

    fn push_clip_layer(&mut self, fill: peniko::Fill, transform: Affine, clip: &impl Shape) {
        if self.skipping() || !self.push_clip(fill, transform, clip) {
            self.push_skipped();
            return;
        }
        self.layers.push(Layer::Pushed(1));
    }

    fn push_mask_layer(
        &mut self,
        _fill: peniko::Fill,
        _mode: MaskMode,
        _transform: Affine,
        _clip: &impl Shape,
    ) {
        // The mask is drawn after the content it masks, which PDF cannot
        // express; leaving the mask out shows the content unmasked.
        self.push_skipped();
    }

    fn pop_layer(&mut self) {
        match self.layers.pop() {
            Some(Layer::Pushed(n)) => {
                for _ in 0..n {
                    self.surface.pop();
                }
            }
            Some(Layer::Skipped) => self.skipping = self.skipping.saturating_sub(1),
            None => {}
        }
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        _anti_aliasing: AntiAliasing,
    ) {
        if self.skipping() || style.width <= 0.0 {
            return;
        }
        let Some(paint) = stroke_paint(brush.into(), brush_transform) else {
            return;
        };
        let Some(path) = to_path(shape, Affine::IDENTITY) else {
            return;
        };
        self.surface.push_transform(&to_transform(transform));
        self.surface.set_fill(None);
        self.surface.set_stroke(Some(pdf_stroke(style, paint)));
        self.surface.draw_path(&path);
        self.surface.set_stroke(None);
        self.surface.pop();
    }

    fn fill<'a>(
        &mut self,
        style: peniko::Fill,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        _anti_aliasing: AntiAliasing,
    ) {
        if self.skipping() {
            return;
        }
        self.fill_with(
            fill_rule(style),
            transform,
            brush.into(),
            brush_transform,
            shape,
        );
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        _hint: bool,
        normalized_coords: &'a [NormalizedCoord],
        embolden: Vec2,
        style: impl Into<StyleRef<'a>>,
        brush: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
        _anti_aliasing: AntiAliasing,
    ) {
        if self.skipping() || !font_size.is_finite() || font_size <= 0.0 || brush_alpha <= 0.0 {
            return;
        }
        let glyphs: Vec<Glyph> = glyphs.collect();
        if glyphs.is_empty() {
            return;
        }
        let Some(pdf_font) = self.resources.font(font, normalized_coords) else {
            return;
        };
        let chars = self.resources.chars(font);

        let paint = match brush.into() {
            Paint::Solid(color) => {
                let mut color = color;
                color.components[3] *= brush_alpha;
                if color.components[3] <= 0.0 {
                    return;
                }
                let (paint, opacity) = solid(color);
                Some((krilla::paint::Paint::from(paint), opacity))
            }
            Paint::Gradient(gradient) => {
                gradient_paint(gradient, None).map(|p| (p, normalized(brush_alpha)))
            }
            _ => None,
        };
        let Some((paint, opacity)) = paint else {
            return;
        };
        match style.into() {
            StyleRef::Fill(rule) => {
                self.surface.set_fill(Some(PdfFill {
                    paint: paint.clone(),
                    opacity,
                    rule: fill_rule(rule),
                }));
                // Synthetic bold: grow the outlines by stroking them too.
                let grow = embolden.x.max(embolden.y);
                if grow > 0.0 {
                    self.surface.set_stroke(Some(PdfStroke {
                        paint,
                        width: (grow * 2.0) as f32,
                        opacity,
                        line_join: LineJoin::Round,
                        ..PdfStroke::default()
                    }));
                } else {
                    self.surface.set_stroke(None);
                }
            }
            StyleRef::Stroke(stroke) => {
                self.surface.set_fill(None);
                self.surface
                    .set_stroke(Some(pdf_stroke(stroke, (paint, opacity))));
            }
        }

        // Glyph positions are absolute; krilla places each glyph after the
        // previous one's advance, so the advances are the gaps between them.
        let mut text = String::new();
        let mut run: Vec<KrillaGlyph> = Vec::with_capacity(glyphs.len());
        let (x0, y0) = (glyphs[0].x, glyphs[0].y);
        for (i, glyph) in glyphs.iter().enumerate() {
            let start = text.len();
            if let Some(s) = chars.get(&glyph.id) {
                text.push_str(s);
            }
            let advance = glyphs.get(i + 1).map_or(0.0, |next| next.x - glyph.x);
            run.push(KrillaGlyph::new(
                GlyphId::new(glyph.id),
                advance / font_size,
                0.0,
                (y0 - glyph.y) / font_size,
                0.0,
                start..text.len(),
                None,
            ));
        }

        self.surface.push_transform(&to_transform(transform));
        match glyph_transform {
            None => {
                self.surface.draw_glyphs(
                    Point::from_xy(x0, y0),
                    &run,
                    pdf_font,
                    &text,
                    font_size,
                    false,
                );
            }
            Some(glyph_transform) => {
                // Each glyph is transformed about its own origin.
                for (glyph, krilla_glyph) in glyphs.iter().zip(&run) {
                    let mut single = krilla_glyph.clone();
                    single.x_advance = 0.0;
                    single.y_offset = 0.0;
                    let range = single.text_range.clone();
                    single.text_range = 0..range.len();
                    let place =
                        Affine::translate((glyph.x as f64, glyph.y as f64)) * glyph_transform;
                    self.surface.push_transform(&to_transform(place));
                    self.surface.draw_glyphs(
                        Point::from_xy(0.0, 0.0),
                        std::slice::from_ref(&single),
                        pdf_font.clone(),
                        &text[range],
                        font_size,
                        false,
                    );
                    self.surface.pop();
                }
            }
        }
        self.surface.pop();
        self.surface.set_stroke(None);
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        box_shape: &NonUniformRoundedRect,
        offset: Vec2,
        spread: f64,
        std_dev: f64,
        color: Color,
        kind: BoxShadowKind,
    ) {
        if self.skipping() || color.components[3] <= 0.0 {
            return;
        }
        let geometry = anyrender::BoxShadowGeometry::new(box_shape, offset, spread, std_dev, kind);
        let Some(area) = to_path(&geometry.area, transform) else {
            return;
        };
        self.surface.push_clip_path(&area, &FillRule::NonZero);
        // A blur is approximated by layers spread to the quantiles of a normal
        // distribution, so coverage falls off like the blurred edge would.
        let steps: &[f64] = if geometry.std_dev < 0.5 {
            &[0.0]
        } else {
            &[-1.534, -0.887, -0.489, -0.157, 0.157, 0.489, 0.887, 1.534]
        };
        let alpha = color.components[3];
        let layer_alpha = 1.0 - (1.0 - alpha).powf(1.0 / steps.len() as f32);
        let mut layer_color = color;
        layer_color.components[3] = layer_alpha;
        let (paint, opacity) = solid(layer_color);
        self.surface.set_stroke(None);
        self.surface.set_fill(Some(PdfFill {
            paint: paint.into(),
            opacity,
            rule: FillRule::EvenOdd,
        }));
        for z in steps {
            let grow = z * geometry.std_dev;
            let path = match kind {
                BoxShadowKind::Outset | BoxShadowKind::OutsetUnclipped => {
                    to_path(&geometry.shadow.spread(grow), transform)
                }
                BoxShadowKind::Inset => {
                    // Inside the box, outside the (offset, shrunk) hole.
                    let mut ring = geometry.box_shape.rect.inflate(1.0, 1.0).to_path(TOLERANCE);
                    ring.extend(geometry.shadow.spread(-grow).path_elements(TOLERANCE));
                    to_path(&ring, transform)
                }
            };
            if let Some(path) = path {
                self.surface.draw_path(&path);
            }
        }
        self.surface.pop();
    }
}

/// Whether a filter blurs its content (a drop shadow keeps the content sharp
/// and only loses its shadow, so it does not count).
fn blurs(filter: &Filter) -> bool {
    filter.nodes().iter().any(|node| {
        matches!(
            &node.effect,
            anyrender::filters::FilterEffect::GaussianBlur(blur)
                if blur.std_deviation_x > 0.3 || blur.std_deviation_y > 0.3
        )
    })
}

fn normalized(v: f32) -> NormalizedF32 {
    NormalizedF32::new(v.clamp(0.0, 1.0)).unwrap_or(NormalizedF32::ONE)
}

fn solid(color: Color) -> (rgb::Color, NormalizedF32) {
    let rgba = color.to_rgba8();
    (
        rgb::Color::new(rgba.r, rgba.g, rgba.b),
        normalized(color.components[3]),
    )
}

fn fill_rule(fill: peniko::Fill) -> FillRule {
    match fill {
        peniko::Fill::NonZero => FillRule::NonZero,
        peniko::Fill::EvenOdd => FillRule::EvenOdd,
    }
}

fn to_transform(a: Affine) -> Transform {
    let [sx, ky, kx, sy, tx, ty] = a.as_coeffs().map(|v| v as f32);
    Transform::from_row(sx, ky, kx, sy, tx, ty)
}

fn invertible(a: Affine) -> Option<Affine> {
    (a.determinant().abs() > 1e-12).then(|| a.inverse())
}

/// `shape`, transformed by `transform`, as a krilla path; `None` if empty or
/// not finite.
fn to_path(shape: &impl Shape, transform: Affine) -> Option<Path> {
    let mut builder = PathBuilder::new();
    let identity = transform == Affine::IDENTITY;
    let map = |p: kurbo::Point| {
        let p = if identity { p } else { transform * p };
        (p.x as f32, p.y as f32)
    };
    for el in shape.path_elements(TOLERANCE) {
        match el {
            PathEl::MoveTo(p) => {
                let (x, y) = map(p);
                builder.move_to(x, y);
            }
            PathEl::LineTo(p) => {
                let (x, y) = map(p);
                builder.line_to(x, y);
            }
            PathEl::QuadTo(p1, p) => {
                let ((x1, y1), (x, y)) = (map(p1), map(p));
                builder.quad_to(x1, y1, x, y);
            }
            PathEl::CurveTo(p1, p2, p) => {
                let ((x1, y1), (x2, y2), (x, y)) = (map(p1), map(p2), map(p));
                builder.cubic_to(x1, y1, x2, y2, x, y);
            }
            PathEl::ClosePath => builder.close(),
        }
    }
    builder.finish()
}

fn blend_mode(mix: Mix) -> Option<krilla::blend::BlendMode> {
    use krilla::blend::BlendMode as B;
    Some(match mix {
        Mix::Normal => return None,
        Mix::Multiply => B::Multiply,
        Mix::Screen => B::Screen,
        Mix::Overlay => B::Overlay,
        Mix::Darken => B::Darken,
        Mix::Lighten => B::Lighten,
        Mix::ColorDodge => B::ColorDodge,
        Mix::ColorBurn => B::ColorBurn,
        Mix::HardLight => B::HardLight,
        Mix::SoftLight => B::SoftLight,
        Mix::Difference => B::Difference,
        Mix::Exclusion => B::Exclusion,
        Mix::Hue => B::Hue,
        Mix::Saturation => B::Saturation,
        Mix::Color => B::Color,
        Mix::Luminosity => B::Luminosity,
        #[allow(unreachable_patterns)]
        _ => return None,
    })
}

fn spread(extend: Extend) -> SpreadMethod {
    match extend {
        Extend::Pad => SpreadMethod::Pad,
        Extend::Repeat => SpreadMethod::Repeat,
        Extend::Reflect => SpreadMethod::Reflect,
    }
}

fn gradient_paint(
    gradient: &Gradient,
    brush_transform: Option<Affine>,
) -> Option<krilla::paint::Paint> {
    let stops: Vec<Stop> = gradient
        .stops
        .iter()
        .map(|stop| {
            let color = stop.color.to_alpha_color::<Srgb>();
            let rgba = color.to_rgba8();
            Stop {
                offset: normalized(stop.offset),
                color: rgb::Color::new(rgba.r, rgba.g, rgba.b).into(),
                opacity: normalized(color.components[3]),
            }
        })
        .collect();
    if stops.is_empty() {
        return None;
    }
    let transform = to_transform(brush_transform.unwrap_or(Affine::IDENTITY));
    let spread_method = spread(gradient.extend);
    Some(match gradient.kind {
        GradientKind::Linear(pos) => LinearGradient {
            x1: pos.start.x as f32,
            y1: pos.start.y as f32,
            x2: pos.end.x as f32,
            y2: pos.end.y as f32,
            transform,
            spread_method,
            stops,
            anti_alias: true,
        }
        .into(),
        GradientKind::Radial(pos) => RadialGradient {
            fx: pos.start_center.x as f32,
            fy: pos.start_center.y as f32,
            fr: pos.start_radius,
            cx: pos.end_center.x as f32,
            cy: pos.end_center.y as f32,
            cr: pos.end_radius,
            transform,
            spread_method,
            stops,
            anti_alias: true,
        }
        .into(),
        GradientKind::Sweep(pos) => SweepGradient {
            cx: pos.center.x as f32,
            cy: pos.center.y as f32,
            start_angle: pos.start_angle.to_degrees(),
            end_angle: pos.end_angle.to_degrees(),
            transform,
            spread_method,
            stops,
            anti_alias: true,
        }
        .into(),
    })
}

fn stroke_paint(
    brush: PaintRef<'_>,
    brush_transform: Option<Affine>,
) -> Option<(krilla::paint::Paint, NormalizedF32)> {
    match brush {
        Paint::Solid(color) if color.components[3] > 0.0 => {
            let (paint, opacity) = solid(color);
            Some((paint.into(), opacity))
        }
        Paint::Gradient(gradient) => {
            gradient_paint(gradient, brush_transform).map(|p| (p, NormalizedF32::ONE))
        }
        _ => None,
    }
}

fn pdf_stroke(
    style: &Stroke,
    (paint, opacity): (krilla::paint::Paint, NormalizedF32),
) -> PdfStroke {
    let dash = (!style.dash_pattern.is_empty()).then(|| StrokeDash {
        array: style.dash_pattern.iter().map(|v| *v as f32).collect(),
        offset: style.dash_offset as f32,
    });
    PdfStroke {
        paint,
        width: style.width as f32,
        miter_limit: style.miter_limit as f32,
        line_cap: match style.start_cap {
            kurbo::Cap::Butt => LineCap::Butt,
            kurbo::Cap::Round => LineCap::Round,
            kurbo::Cap::Square => LineCap::Square,
        },
        line_join: match style.join {
            kurbo::Join::Bevel => LineJoin::Bevel,
            kurbo::Join::Miter => LineJoin::Miter,
            kurbo::Join::Round => LineJoin::Round,
        },
        opacity,
        dash,
    }
}

/// Font variation coordinates from anyrender's normalized ones (in `fvar`
/// axis order), as user-space values. `avar` remapping is not undone, so
/// fonts with one can land slightly off the requested instance.
fn user_coords(data: &[u8], index: u32, coords: &[NormalizedCoord]) -> Vec<(Tag, f32)> {
    use skrifa::MetadataProvider as _;
    if coords.iter().all(|c| *c == 0) {
        return Vec::new();
    }
    let Ok(font) = skrifa::FontRef::from_index(data, index) else {
        return Vec::new();
    };
    font.axes()
        .iter()
        .zip(coords)
        .map(|(axis, coord)| {
            let n = *coord as f32 / 16384.0;
            let value = if n < 0.0 {
                axis.default_value() + n * (axis.default_value() - axis.min_value())
            } else {
                axis.default_value() + n * (axis.max_value() - axis.default_value())
            };
            (Tag::new(&axis.tag().to_be_bytes()), value)
        })
        .collect()
}

/// For each glyph the text it stands for, so PDF viewers can search and copy
/// it: from the font's character map (the lowest code point when several
/// share a glyph), and for glyphs only shaping produces, from the
/// substitutions that make them: a ligature stands for its components'
/// text, an alternate form for its original's.
fn glyph_text(data: &[u8], index: u32) -> HashMap<u32, String> {
    use skrifa::MetadataProvider as _;
    let Ok(font) = skrifa::FontRef::from_index(data, index) else {
        return HashMap::new();
    };
    let mut lowest: HashMap<u32, char> = HashMap::new();
    // Ligature characters (U+FB00 "ﬀ" to U+FB4F) are only used when the
    // font doesn't say which letters the glyph joins: copied text should
    // read "fifty", not "ﬁfty".
    let mut presentation: HashMap<u32, char> = HashMap::new();
    for (codepoint, glyph) in font.charmap().mappings() {
        let Some(c) = char::from_u32(codepoint) else {
            continue;
        };
        if c.is_control() {
            continue;
        }
        if ('\u{FB00}'..='\u{FB4F}').contains(&c) {
            presentation.entry(glyph.to_u32()).or_insert(c);
            continue;
        }
        lowest
            .entry(glyph.to_u32())
            .and_modify(|existing| {
                if c < *existing {
                    *existing = c;
                }
            })
            .or_insert(c);
    }
    let mut map: HashMap<u32, String> = lowest
        .into_iter()
        .map(|(glyph, c)| (glyph, c.to_string()))
        .collect();
    // A substitution may start from a glyph another one produced (an
    // alternate of a ligature); a few passes reach those too.
    let substitutions = substitutions(&font);
    for _ in 0..4 {
        let mut added = false;
        for (glyph, sources) in &substitutions {
            if map.contains_key(glyph) {
                continue;
            }
            let text: Option<String> = sources
                .iter()
                .map(|g| map.get(g).map(String::as_str))
                .collect();
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                map.insert(*glyph, text);
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    for (glyph, c) in presentation {
        map.entry(glyph).or_insert_with(|| c.to_string());
    }
    map
}

/// Each glyph the font's GSUB table can substitute in, with the glyphs it
/// replaces: single and alternate substitutions (one for one) and ligatures
/// (one for several). Contextual lookups only point at these.
fn substitutions(font: &skrifa::FontRef) -> Vec<(u32, Vec<u32>)> {
    use skrifa::raw::TableProvider as _;
    use skrifa::raw::tables::gsub::{
        AlternateSubst, LigatureSubst, SingleSubst, SubstitutionSubtables,
    };
    let mut out = Vec::new();
    let Ok(list) = font.gsub().and_then(|gsub| gsub.lookup_list()) else {
        return out;
    };
    let lookups = list.lookups();
    for i in 0..lookups.len() {
        let Ok(subtables) = lookups.get(i).and_then(|lookup| lookup.subtables()) else {
            continue;
        };
        match subtables {
            SubstitutionSubtables::Single(tables) => {
                for table in tables.iter().flatten() {
                    match table {
                        SingleSubst::Format1(t) => {
                            let Ok(coverage) = t.coverage() else { continue };
                            let delta = t.delta_glyph_id() as i32;
                            for g in coverage.iter() {
                                let g = g.to_u32();
                                // The delta is added modulo 65536.
                                let to = (g as i32 + delta).rem_euclid(0x10000) as u32;
                                out.push((to, vec![g]));
                            }
                        }
                        SingleSubst::Format2(t) => {
                            let Ok(coverage) = t.coverage() else { continue };
                            for (g, to) in coverage.iter().zip(t.substitute_glyph_ids()) {
                                out.push((to.get().to_u32(), vec![g.to_u32()]));
                            }
                        }
                        _ => {}
                    }
                }
            }
            SubstitutionSubtables::Alternate(tables) => {
                for table in tables.iter().flatten() {
                    let AlternateSubst::Format1(t) = table else {
                        continue;
                    };
                    let Ok(coverage) = t.coverage() else { continue };
                    for (g, set) in coverage.iter().zip(t.alternate_sets().iter()) {
                        let Ok(set) = set else { continue };
                        for alternate in set.alternate_glyph_ids() {
                            out.push((alternate.get().to_u32(), vec![g.to_u32()]));
                        }
                    }
                }
            }
            SubstitutionSubtables::Ligature(tables) => {
                for table in tables.iter().flatten() {
                    let LigatureSubst::Format1(t) = table else {
                        continue;
                    };
                    let Ok(coverage) = t.coverage() else { continue };
                    for (first, set) in coverage.iter().zip(t.ligature_sets().iter()) {
                        let Ok(set) = set else { continue };
                        for ligature in set.ligatures().iter().flatten() {
                            let mut parts = vec![first.to_u32()];
                            parts.extend(
                                ligature
                                    .component_glyph_ids()
                                    .iter()
                                    .map(|g| g.get().to_u32()),
                            );
                            out.push((ligature.ligature_glyph().to_u32(), parts));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Decoded pixels as a PDF image: 8-bit RGB plus an alpha channel when any
/// pixel is translucent.
#[derive(Clone)]
struct RasterImage {
    id: (u64, u32, u32),
    rgb: Arc<Vec<u8>>,
    alpha: Option<Arc<Vec<u8>>>,
}

impl Hash for RasterImage {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl CustomImage for RasterImage {
    fn color_channel(&self) -> &[u8] {
        &self.rgb
    }

    fn alpha_channel(&self) -> Option<&[u8]> {
        self.alpha.as_deref().map(Vec::as_slice)
    }

    fn bits_per_component(&self) -> BitsPerComponent {
        BitsPerComponent::Eight
    }

    fn size(&self) -> (u32, u32) {
        (self.id.1, self.id.2)
    }

    fn icc_profile(&self) -> Option<&[u8]> {
        None
    }

    fn color_space(&self) -> ImageColorspace {
        ImageColorspace::Rgb
    }
}

fn raster_image(brush: &ImageBrushRef, width: u32, height: u32) -> Option<Image> {
    let data = brush.image;
    let (w, h) = (data.width, data.height);
    let bytes = data.data.data();
    if bytes.len() < w as usize * h as usize * 4 {
        return None;
    }
    // Straight (not premultiplied) RGBA.
    let mut rgba = bytes[..w as usize * h as usize * 4].to_vec();
    for px in rgba.as_chunks_mut::<4>().0 {
        if data.format == ImageFormat::Bgra8 {
            px.swap(0, 2);
        }
        if data.alpha_type == ImageAlphaType::AlphaPremultiplied && px[3] != 0 && px[3] != 255 {
            let a = px[3] as u32;
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let rgba = if (width, height) != (w, h) {
        let source = image::RgbaImage::from_raw(w, h, rgba)?;
        image::imageops::resize(
            &source,
            width,
            height,
            image::imageops::FilterType::Triangle,
        )
        .into_raw()
    } else {
        rgba
    };
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    let mut alpha = Vec::with_capacity(width as usize * height as usize);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
        alpha.push(px[3]);
    }
    let opaque = alpha.iter().all(|a| *a == 255);
    let image = RasterImage {
        id: (data.data.id(), width, height),
        rgb: Arc::new(rgb),
        alpha: (!opaque).then(|| Arc::new(alpha)),
    };
    Image::from_custom(image, true).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Rect;

    #[test]
    fn transforms_map_like_kurbo() {
        let a = Affine::new([2.0, 0.5, -0.25, 3.0, 10.0, 20.0]);
        let t = to_transform(a);
        let p = a * kurbo::Point::new(4.0, 5.0);
        let x = t.sx() * 4.0 + t.kx() * 5.0 + t.tx();
        let y = t.ky() * 4.0 + t.sy() * 5.0 + t.ty();
        assert!((x as f64 - p.x).abs() < 1e-4 && (y as f64 - p.y).abs() < 1e-4);
    }

    #[test]
    fn empty_shapes_have_no_path() {
        assert!(to_path(&Rect::new(0.0, 0.0, 10.0, 10.0), Affine::IDENTITY).is_some());
        assert!(to_path(&kurbo::BezPath::new(), Affine::IDENTITY).is_none());
    }

    #[test]
    fn bundled_font_maps_glyphs_back_to_text() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Geist-Regular.ttf"
        ))
        .unwrap();
        let text = glyph_text(&data, 0);
        use skrifa::MetadataProvider as _;
        let font = skrifa::FontRef::new(&data).unwrap();
        let a = font.charmap().map('a').unwrap();
        assert_eq!(text.get(&a.to_u32()).map(String::as_str), Some("a"));
        let space = font.charmap().map(' ').unwrap();
        assert_eq!(text.get(&space.to_u32()).map(String::as_str), Some(" "));
        // Geist sets "tt" as one glyph, which has no character of its own,
        // and "fi" as one its character map gives U+FB01.
        assert!(text.values().any(|t| t == "tt"));
        let fi = font.charmap().map('\u{FB01}').unwrap();
        assert_eq!(text.get(&fi.to_u32()).map(String::as_str), Some("fi"));
    }
}
