//! Turns a [`Recipe`] into pixels: every dot of the Braille field is
//! shaded from the foreground and background, then painted as a square of
//! whole device pixels.

use crate::background::{PreparedBackground, Tone};
use crate::field::{ALPHA_LIT, ALPHA_SIG, FLAT_THRESHOLD, Geometry, SHEET, bayer, bayer2};
use crate::foreground::{ForegroundSpec, Layers, PreparedForeground, Sample};
use crate::recipe::Recipe;
use image::RgbImage;

/// Where the foreground's design sheet lies on the wallpaper.
struct Placement {
    ws: f32,
    hs: f32,
    design_w: f32,
    turns: u16,
    /// The tilt's sine and cosine.
    tilt: (f32, f32),
    mirror: bool,
    ox: f32,
    oy: f32,
    zoom: f32,
}

impl Placement {
    fn new(spec: &ForegroundSpec, ws: f32, hs: f32) -> Self {
        let turns = spec.quarter_turns();
        Self {
            ws,
            hs,
            design_w: if turns.is_multiple_of(2) { ws } else { hs },
            turns,
            tilt: spec.tilt.to_radians().sin_cos(),
            mirror: spec.mirror,
            ox: spec.x * SHEET,
            oy: spec.y * SHEET,
            zoom: spec.zoom.max(0.05),
        }
    }

    /// The design-sheet point under logical point `(x, y)` of the wallpaper.
    /// The sheet is centred, moved by the offset in screen space (so it moves
    /// the way the user dragged whichever way it is turned), tilted in
    /// screen space (so it tilts the way the slider says, mirrored or not),
    /// mirrored, turned and zoomed about the centre.
    fn to_design(&self, x: f32, y: f32) -> (f32, f32) {
        let (sx, sy) = (x - self.ws / 2.0 - self.ox, y - self.hs / 2.0 - self.oy);
        let (s, c) = self.tilt;
        let mut cx = sx * c + sy * s;
        let cy = -sx * s + sy * c;
        if self.mirror {
            cx = -cx;
        }
        let (u, v) = match self.turns {
            0 => (cx, cy),
            1 => (cy, -cx),
            2 => (-cx, -cy),
            _ => (-cy, cx),
        };
        (
            u / self.zoom + self.design_w / 2.0,
            v / self.zoom + SHEET / 2.0,
        )
    }
}

/// A rectangle of a wallpaper's device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Region {
    pub fn full(w: u32, h: u32) -> Self {
        Self { x: 0, y: 0, w, h }
    }

    /// Whether `len` pixels from `start` touch the region across.
    fn touches_x(&self, start: i32, len: i32) -> bool {
        start + len > self.x as i32 && start < (self.x + self.w) as i32
    }

    /// Whether `len` pixels from `start` touch the region down.
    fn touches_y(&self, start: i32, len: i32) -> bool {
        start + len > self.y as i32 && start < (self.y + self.h) as i32
    }
}

/// Every dot of a wallpaper and how it is lit.
struct DotPlan {
    geom: Geometry,
    /// Top-left device-pixel corner of each dot column and row.
    xs: Vec<i32>,
    ys: Vec<i32>,
    /// Row-major, `xs.len()` per row: 0 unlit, 1–3 ink and 4–6 the accent,
    /// by strength.
    levels: Vec<u8>,
}

/// Moves part of the subject between accent and ink. Below 1 a growing
/// share of accent dots (by a decorrelated dither) turns to ink; above 1,
/// ink turns to accent.
fn apply_warmth(l: &mut Layers, warmth: f32, gx: u32, gy: u32) {
    if (warmth - 1.0).abs() < 1e-3 {
        return;
    }
    let b = bayer2(gx, gy);
    if warmth < 1.0 {
        if b > warmth {
            l.ink = l.ink.max(l.sig * 0.9);
            l.ink_flat = l.ink_flat.max(l.sig_flat);
            l.sig = 0.0;
            l.sig_flat = 0.0;
        }
    } else if b < warmth - 1.0 {
        l.sig = l.sig.max(l.ink);
        l.sig_flat = l.sig_flat.max(l.ink_flat);
        l.ink = 0.0;
        l.ink_flat = 0.0;
    }
}

/// The dot's level from its layers, by the field's thresholds: soft values
/// against the Bayer matrix, strokes and points against a flat threshold,
/// and the accent over ink unless the ink is clearly stronger.
fn classify(l: &Layers, gx: u32, gy: u32) -> u8 {
    let thr = bayer(gx, gy);
    let ink_v = l.ink.max(l.ink_flat);
    let ink_on = l.ink > thr || l.ink_flat > FLAT_THRESHOLD;
    let sig_on = (l.sig > thr && l.sig > 0.12 && l.sig >= ink_v * 0.8) || l.sig_flat > 0.3;
    if sig_on {
        let sig = l.sig.max(l.sig_flat);
        4 + (sig > 0.3) as u8 + (sig > 0.6) as u8
    } else if ink_on {
        1 + (ink_v > 0.6) as u8 + (ink_v > 0.9) as u8
    } else {
        0
    }
}

/// Shades the dots of a `width` x `height` wallpaper that touch `region`;
/// the rest stay unlit.
fn plan(recipe: &Recipe, width: u32, height: u32, region: Region) -> DotPlan {
    let (w, h) = (width.max(1), height.max(1));
    // Logical px per device px: the shorter side is SHEET logical px long.
    let k = SHEET / w.min(h) as f32;
    let geom = Geometry::for_scale(recipe.dots.size.max(0.05) / k);
    let (p, d, gap) = (geom.pitch as f32, geom.dot as f32, geom.gap as f32);
    let (cw, ch) = (geom.cell_w() as f32, geom.cell_h() as f32);
    let ncx = (w as f32 / cw).ceil() as usize + 1;
    let ncy = (h as f32 / ch).ceil() as usize + 1;
    // Centre the field, so a wallpaper's edges are cut evenly.
    let ox = (w as f32 - (ncx as f32 * cw - gap)) / 2.0;
    let oy = (h as f32 - (ncy as f32 * ch - gap)) / 2.0;
    let xs: Vec<i32> = (0..ncx * 2)
        .map(|gx| (ox + (gx / 2) as f32 * cw + (gx % 2) as f32 * p).round() as i32)
        .collect();
    let ys: Vec<i32> = (0..ncy * 4)
        .map(|gy| (oy + (gy / 4) as f32 * ch + (gy % 4) as f32 * p).round() as i32)
        .collect();

    let (ws, hs) = (w as f32 * k, h as f32 * k);
    let place = Placement::new(&recipe.foreground, ws, hs);
    let fg = PreparedForeground::new(&recipe.foreground, place.design_w);
    let bg = PreparedBackground::new(&recipe.background, ws, hs);
    let bg_spec = &recipe.background;
    let warmth = recipe.foreground.warmth;
    let cell_h = ch * k;
    let half = d / 2.0;
    let dot = geom.dot as i32;

    let ncols = xs.len();
    let mut levels = vec![0u8; ncols * ys.len()];
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16);
    let rows_per = ys.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        for (chunk_i, chunk) in levels.chunks_mut(rows_per * ncols).enumerate() {
            let (xs, ys, place, fg, bg) = (&xs, &ys, &place, &fg, &bg);
            scope.spawn(move || {
                for (r, row) in chunk.chunks_mut(ncols).enumerate() {
                    let gy = chunk_i * rows_per + r;
                    if !region.touches_y(ys[gy], dot) {
                        continue;
                    }
                    let y = (ys[gy] as f32 + half) * k;
                    // The row's cell centre, for effects banded by cell rows.
                    let cell_cy = (oy + (gy / 4) as f32 * ch + (3.0 * p + d) / 2.0) * k;
                    for (gx, level) in row.iter_mut().enumerate() {
                        if !region.touches_x(xs[gx], dot) {
                            continue;
                        }
                        let x = (xs[gx] as f32 + half) * k;
                        let (u, v) = place.to_design(x, y);
                        let cell_cx = (ox + (gx / 2) as f32 * cw + (p + d) / 2.0) * k;
                        let (_, cell_v) = place.to_design(cell_cx, cell_cy);
                        let (gxu, gyu) = (gx as u32, gy as u32);
                        let mut l = fg.sample(&Sample {
                            x: u,
                            y: v,
                            row: (cell_v / cell_h).floor() as i32,
                            gx: gxu,
                            gy: gyu,
                        });
                        apply_warmth(&mut l, warmth, gxu, gyu);
                        let b = bg.sample(x, y, gxu, gyu)
                            * bg_spec.strength
                            * bg_spec.fade.weight(x, y, ws, hs)
                            * (1.0 - l.occlude.clamp(0.0, 1.0));
                        if b > 0.0 {
                            let target = match (bg_spec.tone, bg.dithered()) {
                                (Tone::Ink, true) => &mut l.ink,
                                (Tone::Ink, false) => &mut l.ink_flat,
                                (Tone::Accent, true) => &mut l.sig,
                                (Tone::Accent, false) => &mut l.sig_flat,
                            };
                            *target = target.max(b);
                        }
                        *level = classify(&l, gxu, gyu);
                    }
                }
            });
        }
    });
    DotPlan {
        geom,
        xs,
        ys,
        levels,
    }
}

/// The colour of each level over the palette's ground.
fn level_colors(recipe: &Recipe) -> [[u8; 3]; 7] {
    let p = &recipe.palette;
    let grid = recipe.dots.grid.clamp(0.0, 1.0);
    [
        p.ink.over(p.ground, grid),
        p.ink.over(p.ground, ALPHA_LIT[0]),
        p.ink.over(p.ground, ALPHA_LIT[1]),
        p.ink.over(p.ground, ALPHA_LIT[2]),
        p.accent.over(p.ground, ALPHA_SIG[0]),
        p.accent.over(p.ground, ALPHA_SIG[1]),
        p.accent.over(p.ground, ALPHA_SIG[2]),
    ]
}

/// Paints the part of `plan` inside `region` into a buffer of `N`-byte
/// pixels the region's size.
fn paint<const N: usize>(
    plan: &DotPlan,
    colors: &[[u8; N]; 7],
    ground: [u8; N],
    region: Region,
) -> Vec<u8> {
    let (rx, ry) = (region.x as i32, region.y as i32);
    let (w, h) = (region.w as i32, region.h as i32);
    let mut buf = vec![0u8; w as usize * h as usize * N];
    for px in buf.as_chunks_mut::<N>().0 {
        px.copy_from_slice(&ground);
    }
    let d = plan.geom.dot as i32;
    let ncols = plan.xs.len();
    let skip_unlit = colors[0] == ground;
    for (gy, &y0) in plan.ys.iter().enumerate() {
        let (y_lo, y_hi) = ((y0 - ry).max(0), (y0 - ry + d).min(h));
        if y_lo >= y_hi {
            continue;
        }
        let row = &plan.levels[gy * ncols..(gy + 1) * ncols];
        for (&x0, &level) in plan.xs.iter().zip(row) {
            if level == 0 && skip_unlit {
                continue;
            }
            let (x_lo, x_hi) = ((x0 - rx).max(0), (x0 - rx + d).min(w));
            if x_lo >= x_hi {
                continue;
            }
            let c = &colors[level as usize];
            for y in y_lo..y_hi {
                let start = (y * w + x_lo) as usize * N;
                let end = (y * w + x_hi) as usize * N;
                for px in buf[start..end].as_chunks_mut::<N>().0 {
                    px.copy_from_slice(c);
                }
            }
        }
    }
    buf
}

/// Renders `recipe` as a `width` x `height` RGB image.
pub fn render(recipe: &Recipe, width: u32, height: u32) -> RgbImage {
    let (w, h) = (width.max(1), height.max(1));
    let region = Region::full(w, h);
    let plan = plan(recipe, w, h, region);
    let buf = paint(
        &plan,
        &level_colors(recipe),
        recipe.palette.ground.0,
        region,
    );
    RgbImage::from_raw(w, h, buf).expect("buffer matches the image size")
}

/// Renders `recipe` as `width` x `height` opaque BGRA pixels, the layout
/// GPUI's images take.
pub fn render_bgra(recipe: &Recipe, width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width.max(1), height.max(1));
    render_bgra_region(recipe, w, h, Region::full(w, h))
}

/// Renders the `region` of a `width` x `height` wallpaper as BGRA pixels
/// the region's size: the app's preview at actual size, without drawing
/// the whole of a large wallpaper. The region is clipped to the wallpaper.
pub fn render_bgra_region(recipe: &Recipe, width: u32, height: u32, region: Region) -> Vec<u8> {
    let (w, h) = (width.max(1), height.max(1));
    let x = region.x.min(w - 1);
    let y = region.y.min(h - 1);
    let region = Region {
        x,
        y,
        w: region.w.clamp(1, w - x),
        h: region.h.clamp(1, h - y),
    };
    let plan = plan(recipe, w, h, region);
    let bgra = |[r, g, b]: [u8; 3]| [b, g, r, 255];
    let colors = level_colors(recipe).map(bgra);
    paint(&plan, &colors, bgra(recipe.palette.ground.0), region)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::background::{Background, BackgroundSpec};
    use crate::foreground::Foreground;

    fn count_colors(img: &RgbImage) -> std::collections::HashMap<[u8; 3], usize> {
        let mut seen = std::collections::HashMap::new();
        for p in img.pixels() {
            *seen.entry(p.0).or_insert(0) += 1;
        }
        seen
    }

    #[test]
    fn a_plain_field_is_ground_and_unlit_dots() {
        let recipe = Recipe {
            foreground: ForegroundSpec {
                effect: Foreground::None,
                ..Default::default()
            },
            background: BackgroundSpec {
                effect: Background::None,
                ..Default::default()
            },
            ..Default::default()
        };
        let img = render(&recipe, 192, 108);
        let colors = count_colors(&img);
        let ground = recipe.palette.ground.0;
        let unlit = recipe.palette.ink.over(recipe.palette.ground, 0.09);
        assert_eq!(colors.len(), 2, "{colors:?}");
        // At this size dots are 1px at a 2px pitch with 2px gaps between cells.
        assert!(colors[&ground] > colors[&unlit]);
        assert!(colors[&unlit] > 1000);
    }

    #[test]
    fn every_preset_lights_accent_and_ink() {
        for recipe in Recipe::presets() {
            let img = render(&recipe, 480, 300);
            let colors = count_colors(&img);
            let lit = level_colors(&recipe);
            let accent: usize = lit[4..].iter().filter_map(|c| colors.get(c)).sum();
            let ink: usize = lit[1..4].iter().filter_map(|c| colors.get(c)).sum();
            assert!(accent > 50, "{} lit {accent} accent pixels", recipe.name);
            assert!(ink > 20, "{} lit {ink} ink pixels", recipe.name);
        }
    }

    #[test]
    fn bgra_matches_rgb() {
        let recipe = Recipe::default();
        let rgb = render(&recipe, 160, 100);
        let bgra = render_bgra(&recipe, 160, 100);
        for (p, q) in rgb.pixels().zip(bgra.as_chunks::<4>().0) {
            assert_eq!([p.0[2], p.0[1], p.0[0], 255], [q[0], q[1], q[2], q[3]]);
        }
    }

    #[test]
    fn a_region_matches_the_same_pixels_of_the_whole() {
        let recipe = Recipe::preset("splash").unwrap();
        let (w, h) = (640, 400);
        let whole = render_bgra(&recipe, w, h);
        let region = Region {
            x: 301,
            y: 117,
            w: 150,
            h: 90,
        };
        let part = render_bgra_region(&recipe, w, h, region);
        assert_eq!(part.len(), 150 * 90 * 4);
        for row in 0..region.h as usize {
            let start = ((region.y as usize + row) * w as usize + region.x as usize) * 4;
            assert_eq!(
                &part[row * 150 * 4..(row + 1) * 150 * 4],
                &whole[start..start + 150 * 4],
                "row {row}"
            );
        }
        // A region hanging off the edge is clipped.
        let clipped = Region {
            x: 600,
            y: 380,
            w: 100,
            h: 100,
        };
        assert_eq!(
            render_bgra_region(&recipe, w, h, clipped).len(),
            40 * 20 * 4
        );
    }

    #[test]
    fn composition_is_independent_of_output_size() {
        // The same recipe at two sizes lights the same share of accent.
        let recipe = Recipe::preset("helix").unwrap();
        let share = |w, h| {
            let img = render(&recipe, w, h);
            let lit = level_colors(&recipe);
            let colors = count_colors(&img);
            let accent: usize = lit[4..].iter().filter_map(|c| colors.get(c)).sum();
            accent as f32 / (w * h) as f32
        };
        let (a, b) = (share(960, 540), share(1920, 1080));
        assert!((a / b - 1.0).abs() < 0.2, "{a} vs {b}");
    }

    #[test]
    fn turning_a_quarter_swaps_the_design_axes() {
        let spec = ForegroundSpec {
            turn: 90,
            ..Default::default()
        };
        let place = Placement::new(&spec, 1080.0, 2400.0);
        assert_eq!(place.design_w, 2400.0);
        // The screen's top centre is the design sheet's left middle.
        let (u, v) = place.to_design(540.0, 0.0);
        assert!(u.abs() < 1e-3 && (v - 540.0).abs() < 1e-3, "{u} {v}");
        // Unturned, the sheet is the screen.
        let place = Placement::new(&ForegroundSpec::default(), 1920.0, 1080.0);
        let (u, v) = place.to_design(100.0, 200.0);
        assert!((u - 100.0).abs() < 1e-3 && (v - 200.0).abs() < 1e-3);
    }

    #[test]
    fn tilting_turns_the_subject_clockwise() {
        let tilted = |tilt: f32, mirror: bool| {
            let spec = ForegroundSpec {
                tilt,
                mirror,
                ..Default::default()
            };
            Placement::new(&spec, 1920.0, 1080.0)
        };
        // A quarter tilt clockwise brings the sheet's right middle to the
        // screen's bottom middle, mirrored or not (mirroring flips the sheet
        // first, so its left middle lands there instead).
        let (u, v) = tilted(90.0, false).to_design(960.0, 540.0 + 300.0);
        assert!(
            (u - 1260.0).abs() < 1e-2 && (v - 540.0).abs() < 1e-2,
            "{u} {v}"
        );
        let (u, v) = tilted(90.0, true).to_design(960.0, 540.0 + 300.0);
        assert!(
            (u - 660.0).abs() < 1e-2 && (v - 540.0).abs() < 1e-2,
            "{u} {v}"
        );
        // Half a turn of tilt is half a turn.
        let half = ForegroundSpec {
            turn: 180,
            ..Default::default()
        };
        let a = tilted(180.0, false).to_design(300.0, 200.0);
        let b = Placement::new(&half, 1920.0, 1080.0).to_design(300.0, 200.0);
        assert!((a.0 - b.0).abs() < 1e-2 && (a.1 - b.1).abs() < 1e-2);
    }
}
