use crate::tokens::{FilamentTheme, ThemeMode};
use gpui::{
    App, Bounds, ContentMask, Context, Corners, DispatchPhase, Hitbox, HitboxBehavior, Hsla,
    MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, Pixels, Point, Render,
    RenderImage, Rgba, Task, WeakEntity, Window, canvas, div, fill, point, prelude::*, px, size,
};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const BAYER_4X4: [f32; 16] = [
    0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0,
];

const BAYER_THRESH: [f32; 16] = [
    (BAYER_4X4[0] + 0.5) / 16.0,
    (BAYER_4X4[1] + 0.5) / 16.0,
    (BAYER_4X4[2] + 0.5) / 16.0,
    (BAYER_4X4[3] + 0.5) / 16.0,
    (BAYER_4X4[4] + 0.5) / 16.0,
    (BAYER_4X4[5] + 0.5) / 16.0,
    (BAYER_4X4[6] + 0.5) / 16.0,
    (BAYER_4X4[7] + 0.5) / 16.0,
    (BAYER_4X4[8] + 0.5) / 16.0,
    (BAYER_4X4[9] + 0.5) / 16.0,
    (BAYER_4X4[10] + 0.5) / 16.0,
    (BAYER_4X4[11] + 0.5) / 16.0,
    (BAYER_4X4[12] + 0.5) / 16.0,
    (BAYER_4X4[13] + 0.5) / 16.0,
    (BAYER_4X4[14] + 0.5) / 16.0,
    (BAYER_4X4[15] + 0.5) / 16.0,
];

// Filament field tokens, in logical pixels.
const FIELD_PITCH: f32 = 4.0;
const FIELD_CELL_GAP: f32 = 3.0;
const FIELD_DOT: f32 = 2.0;
const FIELD_LENS: f32 = 100.0;
const FIELD_LENS_SQ: f32 = FIELD_LENS * FIELD_LENS;
const ALPHA_UNLIT: f32 = 0.09;
const ALPHA_LIT: [f32; 3] = [0.32, 0.58, 0.92];
const ALPHA_SIG: [f32; 3] = [0.30, 0.62, 1.0];

/// Interactive animation cadence (~24 fps, under the `field-fps` cap of 30) used while
/// hovering, fading the lens/trail, or animating ripples.
const FRAME_INTERVAL_ACTIVE: Duration = Duration::from_millis(42);
/// Resting ambient drift cadence (~12 fps); slow drift + Bayer dithering looks smooth
/// while cutting idle CPU/GPU work in half.
const FRAME_INTERVAL_IDLE: Duration = Duration::from_millis(84);
const FRAME_SECS_IDLE: f32 = 0.084;
/// Cap elapsed `dt` so resuming after the window was hidden/unfocused never leaps.
const MAX_TICK_DT: f32 = 0.1;

/// Target device-pixel extent of one repeating unlit-grid tile (~256 KB instead of an
/// 8-33 MB full-viewport texture) and its 1px transparent gutter to prevent atlas bleed.
const TILE_TARGET_PX: u32 = 256;
const TILE_PAD: u32 = 1;

/// Lit dots are stamped as sprites of 4 dot columns by 4 dot rows (two Braille cells
/// side by side). A drifting field only ever shows about a thousand distinct blocks, so
/// each is rasterized once, and a frame paints ~7x fewer primitives than one quad per
/// lit dot. That matters beyond the tick itself: GPUI copies, sorts and uploads every
/// primitive per frame, and re-presents the whole scene at the display's refresh rate
/// for a second after any input.
const BLOCK_DOT_COLS: u32 = 4;
const BLOCK_DOT_ROWS: u32 = 4;
/// Distinct block sprites kept before the cache is emptied and refilled; the atlas only
/// reclaims space when every sprite in a texture is dropped.
const MAX_BLOCK_SPRITES: usize = 4096;

/// Steps in one turn of the spinner: once around the eight dots of a Braille cell.
pub const SPINNER_FRAME_COUNT: usize = 8;

/// The cell's dots in the order the spinner visits them, as (column, row): clockwise
/// from the top left. Every step moves one dot, including the wrap from the last
/// back to the first, so the loop has no seam.
const SPINNER_PATH: [(u32, u32); SPINNER_FRAME_COUNT] = [
    (0, 0),
    (1, 0),
    (1, 1),
    (1, 2),
    (1, 3),
    (0, 3),
    (0, 2),
    (0, 1),
];

/// Opacity of each dot of `SPINNER_PATH` in `frame`: a head at the field's brightest
/// lit level trailed by its two dimmer ones, the rest at the unlit level.
fn spinner_alphas(frame: usize) -> [f32; SPINNER_FRAME_COUNT] {
    let head = frame % SPINNER_FRAME_COUNT;
    std::array::from_fn(|i| {
        let behind = (head + SPINNER_FRAME_COUNT - i) % SPINNER_FRAME_COUNT;
        match behind {
            0..=2 => ALPHA_LIT[2 - behind],
            _ => ALPHA_UNLIT,
        }
    })
}

/// Paints spinner `frame` as one Braille cell centred in `bounds`, with the field's
/// dot size and pitch snapped to whole device pixels, so it matches the field at
/// every scale whatever fonts are installed.
pub fn paint_spinner(bounds: Bounds<Pixels>, frame: usize, color: Hsla, window: &mut Window) {
    let scale = sanitize_scale(window.scale_factor());
    let geom = DeviceGeometry::for_scale(scale);
    let cell_w = geom.pitch + geom.dot;
    let cell_h = 3 * geom.pitch + geom.dot;
    let center = bounds.center();
    let ox = (f32::from(center.x) * scale - cell_w as f32 / 2.0).round();
    let oy = (f32::from(center.y) * scale - cell_h as f32 / 2.0).round();
    let dot = px(geom.dot as f32 / scale);
    for ((col, row), alpha) in SPINNER_PATH.into_iter().zip(spinner_alphas(frame)) {
        let origin = point(
            px((ox + (col * geom.pitch) as f32) / scale),
            px((oy + (row * geom.pitch) as f32) / scale),
        );
        window.paint_quad(fill(
            Bounds::new(origin, size(dot, dot)),
            color.opacity(alpha),
        ));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BraillePattern {
    /// Slow interference of crossing sine waves.
    Drift,
    /// Rings spreading from random points.
    Ripple,
    /// Drift, frozen.
    Still,
    /// Folded curtains of light hanging from a swaying hem, shimmering with fine rays.
    Aurora,
    /// Soft streaks falling down the dot columns at different speeds.
    Rain,
    /// Slow blobs that merge and split like a lava lamp.
    Lava,
    /// Sparse twinkling stars, with the odd shooting star.
    Stars,
}

impl BraillePattern {
    /// The animations [`BrailleField::cycle_patterns`] rotates through.
    pub const ROTATION: [Self; 6] = [
        Self::Drift,
        Self::Ripple,
        Self::Aurora,
        Self::Rain,
        Self::Lava,
        Self::Stars,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrailleMask {
    None,
    Center,
    Edges,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrailleMode {
    Animated,
    Static,
    Off,
}

impl BrailleMode {
    pub fn from_config_str(s: &str) -> Self {
        match s {
            "static" => Self::Static,
            "off" => Self::Off,
            _ => Self::Animated,
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Animated => "animated",
            Self::Static => "static",
            Self::Off => "off",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Animated => "Animated",
            Self::Static => "Static",
            Self::Off => "Off",
        }
    }

    /// The mode a field set to `self` runs in: under reduced motion
    /// ([`crate::reduced_motion`]) an animated field holds a still frame, as a
    /// Static one does.
    pub fn under_reduced_motion(self, reduced: bool) -> Self {
        if reduced && self == Self::Animated {
            Self::Static
        } else {
            self
        }
    }
}

/// Seconds between the rings the Ripple pattern starts on its own.
const RIPPLE_INTERVAL: f32 = 2.6;

/// When a cycling field may change pattern: only on coming back into view after being
/// out of view for at least `after`, so the change itself is never seen.
#[derive(Debug, Default)]
struct PatternCycle {
    /// `None` until [`BrailleField::cycle_patterns`] turns cycling on.
    after: Option<Duration>,
    hidden_since: Option<Instant>,
}

impl PatternCycle {
    fn hide(&mut self, now: Instant) {
        self.hidden_since.get_or_insert(now);
    }

    /// Returns whether the field should change pattern now that it is back in view.
    fn show(&mut self, now: Instant) -> bool {
        let hidden_since = self.hidden_since.take();
        matches!(
            (self.after, hidden_since),
            (Some(after), Some(since)) if now.saturating_duration_since(since) >= after
        )
    }
}

/// The rotation pattern `roll` picks, never `current`.
fn next_pattern(current: BraillePattern, roll: u64) -> BraillePattern {
    let others: Vec<BraillePattern> = BraillePattern::ROTATION
        .into_iter()
        .filter(|&p| p != current)
        .collect();
    others[(roll % others.len() as u64) as usize]
}

/// A random number from the standard library's per-process random hash keys.
fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher, RandomState};
    RandomState::new().build_hasher().finish()
}

#[derive(Debug, Clone, Copy)]
struct Ripple {
    x: f32,
    y: f32,
    start_t: f32,
}

/// Field geometry snapped to whole device pixels, so every dot is the same size and every
/// gap the same width at any scale factor (no banding, no 2px/1px dot flips).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DeviceGeometry {
    dot: u32,
    pitch: u32,
    gap: u32,
}

impl DeviceGeometry {
    fn for_scale(scale: f32) -> Self {
        let s = sanitize_scale(scale);
        let dot = (FIELD_DOT * s).round().max(1.0) as u32;
        let pitch = ((FIELD_PITCH * s).round() as u32).max(dot + 1);
        let gap = (FIELD_CELL_GAP * s).round() as u32;
        Self { dot, pitch, gap }
    }

    fn cell_w(self) -> u32 {
        2 * self.pitch + self.gap
    }

    fn cell_h(self) -> u32 {
        4 * self.pitch + self.gap
    }

    /// Repeating tile dimensions snapped to whole Braille cells near `TILE_TARGET_PX`.
    fn tile_size(self) -> (u32, u32) {
        let cw = self.cell_w();
        let ch = self.cell_h();
        let cols = (TILE_TARGET_PX / cw).max(1);
        let rows = (TILE_TARGET_PX / ch).max(1);
        (cols * cw, rows * ch)
    }

    /// Top-left device-pixel X coordinates of every dot column and Y coordinates of every
    /// dot row inside a `buf_w` x `buf_h` buffer. Their Cartesian product is the exact
    /// set of dots visited by `for_each_dot`.
    fn dot_axes(self, buf_w: u32, buf_h: u32) -> (Vec<u32>, Vec<u32>) {
        let (cw, ch) = (self.cell_w(), self.cell_h());
        let mut xs = Vec::with_capacity((buf_w / cw + 1) as usize * 2);
        let mut cx = 0u32;
        while cx < buf_w {
            for a in 0..2u32 {
                let x = cx + a * self.pitch;
                if x >= buf_w {
                    break;
                }
                xs.push(x);
            }
            cx += cw;
        }
        let mut ys = Vec::with_capacity((buf_h / ch + 1) as usize * 4);
        let mut cy = 0u32;
        while cy < buf_h {
            for b in 0..4u32 {
                let y = cy + b * self.pitch;
                if y >= buf_h {
                    break;
                }
                ys.push(y);
            }
            cy += ch;
        }
        (xs, ys)
    }

    /// Calls `f(gx, gy, x, y)` for every dot whose top-left corner lies inside a
    /// `buf_w` x `buf_h` device-pixel buffer. `gx`/`gy` are the dot's column/row in the
    /// whole field (for dithering); `x`/`y` its top-left corner in device pixels.
    fn for_each_dot(self, buf_w: u32, buf_h: u32, mut f: impl FnMut(usize, usize, u32, u32)) {
        let (cw, ch) = (self.cell_w(), self.cell_h());
        let mut j = 0usize;
        let mut cy = 0u32;
        while cy < buf_h {
            let mut i = 0usize;
            let mut cx = 0u32;
            while cx < buf_w {
                for b in 0..4u32 {
                    let y = cy + b * self.pitch;
                    if y >= buf_h {
                        break;
                    }
                    for a in 0..2u32 {
                        let x = cx + a * self.pitch;
                        if x >= buf_w {
                            break;
                        }
                        f(i * 2 + a as usize, j * 4 + b as usize, x, y);
                    }
                }
                i += 1;
                cx += cw;
            }
            j += 1;
            cy += ch;
        }
    }
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Rasterizes the resting texture (every dot at `alpha`) into a BGRA buffer, the channel
/// order GPUI's `RenderImage` expects.
#[cfg(test)]
fn rasterize_unlit_grid(
    buf_w: u32,
    buf_h: u32,
    geom: DeviceGeometry,
    rgb: [u8; 3],
    alpha: u8,
) -> Vec<u8> {
    let stride = buf_w as usize * 4;
    let mut raw = vec![0u8; stride * buf_h as usize];
    let px_bgra = [rgb[2], rgb[1], rgb[0], alpha];
    geom.for_each_dot(buf_w, buf_h, |_, _, x0, y0| {
        let x1 = (x0 + geom.dot).min(buf_w);
        let y1 = (y0 + geom.dot).min(buf_h);
        for y in y0..y1 {
            let row = y as usize * stride;
            for x in x0..x1 {
                let idx = row + x as usize * 4;
                raw[idx..idx + 4].copy_from_slice(&px_bgra);
            }
        }
    });
    raw
}

/// Rasterizes one repeating resting-grid tile of `tile_w` x `tile_h` dots surrounded by a
/// `TILE_PAD`-pixel transparent border, so GPUI's linear atlas sampler can never bleed
/// from neighboring atlas entries along the tile's edges.
fn rasterize_unlit_tile(
    tile_w: u32,
    tile_h: u32,
    geom: DeviceGeometry,
    rgb: [u8; 3],
    alpha: u8,
) -> (u32, u32, Vec<u8>) {
    let img_w = tile_w + 2 * TILE_PAD;
    let img_h = tile_h + 2 * TILE_PAD;
    let stride = img_w as usize * 4;
    let mut raw = vec![0u8; stride * img_h as usize];
    let px_bgra = [rgb[2], rgb[1], rgb[0], alpha];
    geom.for_each_dot(tile_w, tile_h, |_, _, x0, y0| {
        let x1 = (x0 + geom.dot).min(tile_w);
        let y1 = (y0 + geom.dot).min(tile_h);
        for y in y0..y1 {
            let row = (y + TILE_PAD) as usize * stride;
            for x in x0..x1 {
                let idx = row + (x + TILE_PAD) as usize * 4;
                raw[idx..idx + 4].copy_from_slice(&px_bgra);
            }
        }
    });
    (img_w, img_h, raw)
}

/// One lit dot: top-left corner in device pixels relative to the field origin, its
/// column/row in the dot grid, and its colour level (0..=2 ink, 3..=5 sig, by strength).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LitDot {
    x: u32,
    y: u32,
    gx: u32,
    gy: u32,
    level: u8,
}

/// A block of `BLOCK_DOT_COLS` x `BLOCK_DOT_ROWS` dots with at least one lit, at its
/// top-left corner in device pixels. `key` holds 3 bits per dot, at bit
/// `3 * (row * BLOCK_DOT_COLS + col)`: 0 for unlit, else the dot's level + 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LitBlock {
    x: u32,
    y: u32,
    key: u64,
}

/// Groups lit dots into blocks. `dots` must be in row-major order (as the lit pass
/// emits them), so each band of `BLOCK_DOT_ROWS` dot rows is contiguous.
fn group_into_blocks(dots: &[LitDot], geom: DeviceGeometry, out: &mut Vec<LitBlock>) {
    out.clear();
    let block_w = geom.cell_w() * (BLOCK_DOT_COLS / 2);
    let cell_h = geom.cell_h();
    let mut keys: Vec<u64> = Vec::new();
    let mut band: Option<u32> = None;
    let flush = |band: u32, keys: &mut [u64], out: &mut Vec<LitBlock>| {
        for (col, key) in keys.iter_mut().enumerate() {
            if *key != 0 {
                out.push(LitBlock {
                    x: col as u32 * block_w,
                    y: band * cell_h,
                    key: *key,
                });
                *key = 0;
            }
        }
    };
    for d in dots {
        let b = d.gy / BLOCK_DOT_ROWS;
        if band != Some(b) {
            debug_assert!(
                band.is_none_or(|prev| prev < b),
                "lit dots out of row order"
            );
            if let Some(prev) = band {
                flush(prev, &mut keys, out);
            }
            band = Some(b);
        }
        let col = (d.gx / BLOCK_DOT_COLS) as usize;
        if col >= keys.len() {
            keys.resize(col + 1, 0);
        }
        let bit = (d.gy % BLOCK_DOT_ROWS) * BLOCK_DOT_COLS + d.gx % BLOCK_DOT_COLS;
        keys[col] |= u64::from(d.level + 1) << (3 * bit);
    }
    if let Some(prev) = band {
        flush(prev, &mut keys, out);
    }
}

/// Device-pixel size of one block sprite, without its transparent padding.
fn block_size(geom: DeviceGeometry) -> (u32, u32) {
    // Dot columns sit at 0, pitch, cell_w, cell_w + pitch; dot rows every pitch.
    (
        geom.cell_w() + geom.pitch + geom.dot,
        3 * geom.pitch + geom.dot,
    )
}

/// Rasterizes one block sprite (BGRA, straight alpha, `TILE_PAD` transparent border).
/// `colors` are the six lit levels.
fn rasterize_block(key: u64, geom: DeviceGeometry, colors: &[[u8; 4]; 6]) -> (u32, u32, Vec<u8>) {
    let (bw, bh) = block_size(geom);
    let img_w = bw + 2 * TILE_PAD;
    let img_h = bh + 2 * TILE_PAD;
    let stride = img_w as usize * 4;
    let mut raw = vec![0u8; stride * img_h as usize];
    for bit in 0..BLOCK_DOT_COLS * BLOCK_DOT_ROWS {
        let state = (key >> (3 * bit)) & 0b111;
        if state == 0 {
            continue;
        }
        let px_bgra = colors[(state as usize - 1).min(5)];
        let (col, row) = (bit % BLOCK_DOT_COLS, bit / BLOCK_DOT_COLS);
        let x0 = (col / 2) * geom.cell_w() + (col % 2) * geom.pitch + TILE_PAD;
        let y0 = row * geom.pitch + TILE_PAD;
        for y in y0..y0 + geom.dot {
            let line = y as usize * stride;
            for x in x0..x0 + geom.dot {
                let idx = line + x as usize * 4;
                raw[idx..idx + 4].copy_from_slice(&px_bgra);
            }
        }
    }
    (img_w, img_h, raw)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GeoKey {
    buf_w: u32,
    buf_h: u32,
    scale: f32,
    w: f32,
    h: f32,
    mask: BrailleMask,
}

/// Resize-cached dot axes and time-invariant wave/mask tables. Rebuilt only when bounds,
/// scale factor, or mask changes, so per-frame animation does zero `hypot`/`sqrt` and
/// almost zero `sin`/`cos` calls.
struct GeoCache {
    key: GeoKey,
    col_x: Vec<u32>,
    col_lx: Vec<f32>,
    row_y: Vec<u32>,
    row_ly: Vec<f32>,
    /// Precomputed `sin(r)` and `cos(r)` for Drift's radial wave term, row-major.
    radial_sin: Vec<f32>,
    radial_cos: Vec<f32>,
    /// Precomputed mask weight in `[0.0, 1.0]`, row-major.
    mask_val: Vec<f32>,
    /// Reusable per-column trig scratch buffers (allocated once per resize).
    col_sin1: Vec<f32>,
    col_sin3: Vec<f32>,
    col_cos3: Vec<f32>,
    /// Per-column terms of the row-shaded patterns (see `RowShader`).
    col_terms: Vec<[f32; COL_TERMS]>,
    /// One row of row-shaded pattern values, before mask and density.
    row_vals: Vec<f32>,
}

impl GeoCache {
    fn build(key: GeoKey, geom: DeviceGeometry) -> Self {
        let inv = 1.0 / sanitize_scale(key.scale);
        let half = geom.dot as f32 * 0.5;
        let (col_x, row_y) = geom.dot_axes(key.buf_w, key.buf_h);
        let col_lx: Vec<f32> = col_x.iter().map(|&x| (x as f32 + half) * inv).collect();
        let row_ly: Vec<f32> = row_y.iter().map(|&y| (y as f32 + half) * inv).collect();

        let n_cols = col_x.len();
        let n_rows = row_y.len();
        let total = n_cols * n_rows;
        let mut radial_sin = Vec::with_capacity(total);
        let mut radial_cos = Vec::with_capacity(total);
        let mut mask_val = Vec::with_capacity(total);

        let rx0 = key.w * 0.3;
        let ry0 = key.h * 0.65;
        let inv_hw = 1.0 / (key.w * 0.5).max(1.0);
        let inv_hh = 1.0 / (key.h * 0.5).max(1.0);
        let hw = key.w * 0.5;
        let hh = key.h * 0.5;

        for &ly in &row_ly {
            let rdy = ly - ry0;
            let rdy2 = rdy * rdy;
            let cdy = (ly - hh) * inv_hh;
            let cdy2 = cdy * cdy;
            let ey = ly.min(key.h - ly) / 80.0;

            for &lx in &col_lx {
                let rdx = lx - rx0;
                let r = (rdx * rdx + rdy2).sqrt() * 0.013;
                let (sr, cr) = r.sin_cos();
                radial_sin.push(sr);
                radial_cos.push(cr);

                let m = match key.mask {
                    BrailleMask::Center => {
                        let cdx = (lx - hw) * inv_hw;
                        (((cdx * cdx + cdy2).sqrt() - 0.32) / 0.45).clamp(0.0, 1.0)
                    }
                    BrailleMask::Edges => {
                        let ex = lx.min(key.w - lx) / 120.0;
                        (1.0 - ex.min(ey)).clamp(0.0, 1.0)
                    }
                    BrailleMask::None => 1.0,
                };
                mask_val.push(m);
            }
        }

        Self {
            key,
            col_x,
            col_lx,
            row_y,
            row_ly,
            radial_sin,
            radial_cos,
            mask_val,
            col_sin1: vec![0.0; n_cols],
            col_sin3: vec![0.0; n_cols],
            col_cos3: vec![0.0; n_cols],
            col_terms: vec![[0.0; COL_TERMS]; n_cols],
            row_vals: vec![0.0; n_cols],
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveRipple {
    x: f32,
    y: f32,
    radius: f32,
    amp: f32,
    max_r: f32,
    min_r_sq: f32,
    max_r_sq: f32,
}

#[inline]
fn classify_level(v: f32, sig: f32) -> u8 {
    if sig > 0.12 {
        3 + if sig > 0.6 {
            2
        } else if sig > 0.3 {
            1
        } else {
            0
        }
    } else if v > 0.9 {
        2
    } else if v > 0.6 {
        1
    } else {
        0
    }
}

#[inline]
fn glow_at(x: f32, y: f32, px_t: f32, py_t: f32, strength: f32) -> f32 {
    let ddx = x - px_t;
    let ddy = y - py_t;
    let d2 = ddx * ddx + ddy * ddy;
    if d2 >= FIELD_LENS_SQ {
        return 0.0;
    }
    let q = 1.0 - d2.sqrt() * (1.0 / FIELD_LENS);
    q * q * (3.0 - 2.0 * q) * strength
}

/// Per-column terms a row-shaded pattern keeps in `GeoCache::col_terms`.
const COL_TERMS: usize = 7;

/// Lit threshold for patterns drawn without dithering (Rain, Stars): dithering would break
/// up their thin strokes and single dots, and this way a star fades through the lit
/// levels instead of popping on at its dot's Bayer threshold.
const FLAT_THRESH: f32 = 0.12;

/// Integer hash (lowbias32) for the per-column and per-dot randomness of Rain and Stars.
#[inline]
fn hash32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

/// Uniform `[0, 1)` from the top 24 bits of a hash.
#[inline]
fn unit(h: u32) -> f32 {
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Lava blobs: x angular speed, x phase, y angular speed, y phase, and radius as a
/// fraction of the field's geometric-mean side. Incommensurate speeds keep the lamp
/// from ever settling into a visible loop.
const LAVA_BLOBS: [[f32; 5]; 7] = [
    [0.050, 0.0, 0.110, 1.3, 0.110],
    [0.037, 2.1, 0.083, 4.0, 0.085],
    [0.061, 4.4, 0.127, 2.6, 0.070],
    [0.029, 1.0, 0.071, 5.5, 0.120],
    [0.043, 3.3, 0.097, 0.4, 0.078],
    [0.055, 5.2, 0.061, 3.1, 0.095],
    [0.033, 0.6, 0.139, 1.9, 0.062],
];

const REFLECT: f32 = 1.0;

/// Seconds between shooting stars, and how long one lasts.
const METEOR_PERIOD: f32 = 9.0;
const METEOR_LIFE: f32 = 1.1;
/// Half the width of a shooting star's stroke; wide enough to light a dot or two across
/// at any angle.
const METEOR_HALF_WIDTH: f32 = 5.0;

/// A shooting star: head position, unit direction of travel, tail length, and a
/// brightness that fades in and out over its flight.
#[derive(Debug, Clone, Copy)]
struct Meteor {
    x: f32,
    y: f32,
    dx: f32,
    dy: f32,
    tail: f32,
    fade: f32,
}

impl Meteor {
    /// The shooting star in flight at time `t`, if any. Each `METEOR_PERIOD` slot gets
    /// one, starting high in the field and falling at a random shallow angle.
    fn at(t: f32, w: f32, h: f32) -> Option<Self> {
        let slot = (t / METEOR_PERIOD).floor();
        let age = t - slot * METEOR_PERIOD;
        if !(0.0..METEOR_LIFE).contains(&age) {
            return None;
        }
        let seed = hash32((slot as i64 as u32) ^ 0x5bd1_e995);
        let start_x = w * (0.15 + 0.7 * unit(seed));
        let start_y = h * (0.05 + 0.35 * unit(hash32(seed ^ 1)));
        // 15 to 37 degrees below the horizontal, heading left or right.
        let angle = 0.25 + 0.4 * unit(hash32(seed ^ 2));
        let dir_x = angle.cos() * if seed & 1 == 0 { 1.0 } else { -1.0 };
        let dir_y = angle.sin();
        let travelled = age * 560.0;
        Some(Self {
            x: start_x + dir_x * travelled,
            y: start_y + dir_y * travelled,
            dx: dir_x,
            dy: dir_y,
            tail: travelled.min(170.0),
            fade: (age * (std::f32::consts::PI / METEOR_LIFE)).sin(),
        })
    }

    /// Vertical extent covered by the head and tail, padded by the stroke width.
    fn rows(&self) -> (f32, f32) {
        let tail_y = self.y - self.dy * self.tail;
        (
            self.y.min(tail_y) - METEOR_HALF_WIDTH,
            self.y.max(tail_y) + METEOR_HALF_WIDTH,
        )
    }

    #[inline]
    fn value(&self, lx: f32, ly: f32) -> f32 {
        let rx = lx - self.x;
        let ry = ly - self.y;
        let behind = -(rx * self.dx + ry * self.dy);
        if behind < -3.0 || behind > self.tail {
            return 0.0;
        }
        let across = (rx * self.dy - ry * self.dx).abs() * (1.0 / METEOR_HALF_WIDTH);
        if across >= 1.0 {
            return 0.0;
        }
        let q = 1.0 - behind.max(0.0) / self.tail.max(1.0);
        1.6 * q * q * (1.0 - across * across) * self.fade
    }
}

/// One frame of a pattern whose value is computed a row at a time: per-column terms
/// once (`columns`), then each row from those (`row`). `FieldFrame::lit_dots_with_geo`
/// then applies mask, density, pointer glow and thresholds, as it does for Drift.
enum RowShader {
    Aurora {
        t: f32,
        h: f32,
    },
    Rain {
        t: f32,
        h: f32,
    },
    Lava {
        blobs: [(f32, f32, f32); LAVA_BLOBS.len()],
    },
    Stars {
        t: f32,
        meteor: Option<Meteor>,
    },
}

impl RowShader {
    fn new(pattern: BraillePattern, t: f32, w: f32, h: f32) -> Option<Self> {
        Some(match pattern {
            BraillePattern::Aurora => Self::Aurora { t, h },
            BraillePattern::Rain => Self::Rain { t, h },
            BraillePattern::Lava => {
                let side = (w * h).sqrt();
                Self::Lava {
                    blobs: LAVA_BLOBS.map(|[wx, px, wy, py, rf]| {
                        let r = side * rf;
                        (
                            w * (0.5 + 0.38 * (t * wx + px).sin()),
                            h * (0.5 + 0.42 * (t * wy + py).sin()),
                            r * r,
                        )
                    }),
                }
            }
            BraillePattern::Stars => Self::Stars {
                t,
                meteor: Meteor::at(t, w, h),
            },
            BraillePattern::Drift | BraillePattern::Ripple | BraillePattern::Still => {
                return None;
            }
        })
    }

    /// Whether values are Bayer-dithered (soft fields) or lit at a flat threshold
    /// (thin strokes and points, which dithering would break up).
    fn dithered(&self) -> bool {
        matches!(self, Self::Aurora { .. } | Self::Lava { .. })
    }

    /// Fills the per-column terms for this frame.
    fn columns(&self, col_lx: &[f32], terms: &mut [[f32; COL_TERMS]]) {
        match *self {
            Self::Aurora { t, h } => {
                for (lx, out) in col_lx.iter().zip(terms.iter_mut()) {
                    let lx = *lx;
                    // Two curtain layers, split as sin(a + b) = sin a cos b + cos a sin b
                    // so each dot only multiplies precomputed column and row terms.
                    let (s1, c1) = (lx * 0.028 + t * 0.05).sin_cos();
                    let (s2, c2) = (lx * 0.061 - t * 0.083).sin_cos();
                    let shimmer = (lx * 0.13 + 0.9 * (lx * 0.031 + t * 0.21).sin()).sin();
                    let rays = 0.55 + 0.225 * (1.0 + shimmer);
                    // The hem sways low in the field, so the rays rise through most of
                    // it; they fade out a little above the top edge.
                    let hem = h
                        * (0.8
                            + 0.08 * (lx * 0.0035 + t * 0.09).sin()
                            + 0.04 * (lx * 0.009 - t * 0.16).sin());
                    let inv_rise = 1.0 / (hem + 0.35 * h).max(1.0);
                    *out = [s1, c1, s2, c2, rays, hem, inv_rise];
                }
            }
            Self::Rain { t, h } => {
                for (gx, out) in terms.iter_mut().enumerate() {
                    let seed = hash32((gx as u32).wrapping_mul(0x9e37_79b9) ^ 0x632b_e5ab);
                    if unit(seed) >= 0.5 {
                        *out = [0.0; COL_TERMS];
                        continue;
                    }
                    // Nearer drops fall faster, with longer and brighter streaks.
                    let near = unit(hash32(seed ^ 1));
                    let speed = 45.0 + 135.0 * near;
                    let tail = 70.0 + 170.0 * near;
                    let bright = 0.6 + 0.55 * near;
                    // The cycle is longer than the field, so one subtraction wraps a row.
                    let period = h * (1.05 + 1.0 * unit(hash32(seed ^ 2))) + tail;
                    let head = (t * speed + period * unit(hash32(seed ^ 3))).rem_euclid(period);
                    *out = [head, period, tail, 1.0 / tail, bright, 0.0, 0.0];
                }
            }
            Self::Lava { .. } | Self::Stars { .. } => {}
        }
    }

    /// Fills `row` with this row's values (zero where `mask` is zero). Returns whether
    /// any value is non-zero.
    fn row(
        &self,
        gy: usize,
        ly: f32,
        col_lx: &[f32],
        terms: &[[f32; COL_TERMS]],
        mask: &[f32],
        row: &mut [f32],
    ) -> bool {
        let mut any = false;
        match *self {
            Self::Aurora { t, h } => {
                let (sb1, cb1) = (2.2 * (ly * 0.009 + t * 0.19).sin()
                    + 0.6 * (ly * 0.021 - t * 0.27).sin())
                .sin_cos();
                let (sb2, cb2) = (1.1 * (ly * 0.0071 - t * 0.23).sin()).sin_cos();
                // Below the hem a dim reflection, broken into drifting bands like light
                // on water. Bands are whole Braille cell rows, which keeps the set of
                // block sprites small.
                let inv_reflect = 1.0 / (0.3 * h).max(1.0);
                let band = ((gy / 4) as f32 * 1.9 - t * 1.3).sin();
                let water = REFLECT * (0.3 + 0.7 * band * band);
                for gx in 0..row.len() {
                    let [sa1, ca1, sa2, ca2, rays, hem, inv_rise] = terms[gx];
                    // Curtains hang from a bright hem and fade upwards.
                    let above = hem - ly;
                    let env = if above < 0.0 {
                        let edge = (1.0 + above * (1.0 / 14.0)).max(0.0) * 1.7;
                        let k = (1.0 + above * inv_reflect).max(0.0);
                        edge.max(k * k * water)
                    } else {
                        let k = (1.0 - above * inv_rise).max(0.0);
                        k * (1.0 + 0.7 / (1.0 + above * (1.0 / 20.0)))
                    };
                    row[gx] = if env > 0.0 && mask[gx] > 0.0 {
                        let f1 = 0.5 + 0.5 * (sa1 * cb1 + ca1 * sb1);
                        let f2 = 0.5 + 0.5 * (sa2 * cb2 + ca2 * sb2);
                        any = true;
                        (0.15 + 0.85 * f1 * f1 + 0.3 * f2 * f2) * rays * env * 1.35
                    } else {
                        0.0
                    };
                }
            }
            Self::Rain { .. } => {
                for gx in 0..row.len() {
                    let [head, period, tail, inv_tail, bright, ..] = terms[gx];
                    row[gx] = if bright > 0.0 && mask[gx] > 0.0 {
                        let mut behind = head - ly;
                        if behind < 0.0 {
                            behind += period;
                        }
                        if behind < tail {
                            any = true;
                            if behind < 3.0 {
                                bright * 1.25
                            } else {
                                let q = 1.0 - behind * inv_tail;
                                bright * q * (0.4 + 0.6 * q)
                            }
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    };
                }
            }
            Self::Lava { ref blobs } => {
                let dy2 = blobs.map(|(_, by, _)| (ly - by) * (ly - by) + 1.0);
                for gx in 0..row.len() {
                    row[gx] = if mask[gx] > 0.0 {
                        let lx = col_lx[gx];
                        let mut f = 0.0_f32;
                        for (&(bx, _, r2), &dy2) in blobs.iter().zip(&dy2) {
                            let dx = lx - bx;
                            f += r2 / (dx * dx + dy2);
                        }
                        if f > 0.55 {
                            // A soft rim around the iso-surface (f = 1), brightening
                            // towards each blob's core.
                            any = true;
                            let edge = ((f - 0.55) * 2.5).min(1.0);
                            edge * (0.68 + 0.42 * (1.0 - 1.0 / f).max(0.0))
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    };
                }
            }
            Self::Stars { t, meteor } => {
                let row_seed = (gy as u32).wrapping_mul(0x85eb_ca6b);
                let cell_row_seed = ((gy / 4) as u32).wrapping_mul(0xc2b2_ae35) ^ 0x27d4_eb2f;
                let meteor = meteor.filter(|m| {
                    let (top, bottom) = m.rows();
                    (top..=bottom).contains(&ly)
                });
                for gx in 0..row.len() {
                    if mask[gx] <= 0.0 {
                        row[gx] = 0.0;
                        continue;
                    }
                    let mut v = 0.0_f32;
                    // A few Braille cells hold a large star: a centre dot with arms to its
                    // neighbours that only show near its peak.
                    let cell = hash32(cell_row_seed ^ ((gx / 2) as u32).wrapping_mul(0x9e37_79b9));
                    if cell & 63 == 0 {
                        let dx = (gx & 1) as i32 - ((cell >> 6) & 1) as i32;
                        let dy = (gy & 3) as i32 - 1 - ((cell >> 7) & 1) as i32;
                        let reach = dx.abs() + dy.abs();
                        if reach <= 1 {
                            let b = twinkle(t, cell >> 8) * 1.3;
                            v = if reach == 0 {
                                b
                            } else {
                                (b * 0.75 - 0.3).max(0.0)
                            };
                        }
                    }
                    let seed = hash32(row_seed ^ (gx as u32).wrapping_mul(0x9e37_79b9));
                    if seed & 1023 < 64 {
                        let tier = seed >> 27;
                        let peak = 0.55 + 0.5 * tier as f32 * (1.0 / 31.0);
                        v = v.max(twinkle(t, seed >> 10) * peak);
                    }
                    if let Some(m) = &meteor {
                        v = v.max(m.value(col_lx[gx], ly));
                    }
                    any |= v > 0.0;
                    row[gx] = v;
                }
            }
        }
        any
    }
}

/// A star's brightness in `[0, 1]` at `t`: a smooth rise and fall at a rate and phase
/// taken from `seed`, every 2 to 8 seconds.
#[inline]
fn twinkle(t: f32, seed: u32) -> f32 {
    let rate = 0.12 + 0.35 * (seed & 255) as f32 * (1.0 / 255.0);
    let phase = ((seed >> 8) & 255) as f32 * (1.0 / 256.0);
    let p = t * rate + phase;
    let tri = 1.0 - (2.0 * (p - p.floor()) - 1.0).abs();
    tri * tri * (3.0 - 2.0 * tri)
}

/// Everything the lit-dot pass reads, snapshotted at render time.
#[derive(Debug, Clone)]
struct FieldFrame {
    pattern: BraillePattern,
    mask: BrailleMask,
    density: f32,
    t: f32,
    pointer: (f32, f32),
    lens_intensity: f32,
    trail: Vec<(f32, f32, f32)>,
    ripples: Vec<Ripple>,
}

impl FieldFrame {
    #[inline]
    fn pointer_glow(&self, x: f32, y: f32) -> f32 {
        let mut l = 0.0_f32;
        for &(px_t, py_t, strength) in &self.trail {
            l = l.max(glow_at(x, y, px_t, py_t, strength));
        }
        if self.lens_intensity > 0.01 {
            l = l.max(glow_at(
                x,
                y,
                self.pointer.0,
                self.pointer.1,
                self.lens_intensity,
            ));
        }
        l
    }

    /// Bounding box covering the pointer lens and all active trail points, or `None` when
    /// no glow is active. Dots outside this box skip all glow work.
    fn glow_bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut any = false;

        if self.lens_intensity > 0.01 {
            min_x = min_x.min(self.pointer.0 - FIELD_LENS);
            max_x = max_x.max(self.pointer.0 + FIELD_LENS);
            min_y = min_y.min(self.pointer.1 - FIELD_LENS);
            max_y = max_y.max(self.pointer.1 + FIELD_LENS);
            any = true;
        }
        for &(px_t, py_t, _) in &self.trail {
            min_x = min_x.min(px_t - FIELD_LENS);
            max_x = max_x.max(px_t + FIELD_LENS);
            min_y = min_y.min(py_t - FIELD_LENS);
            max_y = max_y.max(py_t + FIELD_LENS);
            any = true;
        }
        any.then_some((min_x, max_x, min_y, max_y))
    }

    #[cfg(test)]
    fn field_value(&self, w: f32, h: f32, x: f32, y: f32) -> f32 {
        let t = self.t;
        match self.pattern {
            BraillePattern::Drift | BraillePattern::Still => {
                let dx = x - w * 0.3;
                let dy = y - h * 0.65;
                let a = (x * 0.011 + t * 0.35).sin()
                    + (y * 0.019 - t * 0.27).sin()
                    + ((x * 0.6 - y) * 0.008 + t * 0.18).sin()
                    + ((dx * dx + dy * dy).sqrt() * 0.013 - t * 0.5).sin();
                let v = (a + 4.0) / 8.0;
                v * v * 1.7
            }
            BraillePattern::Ripple => {
                let mut sum = 0.0_f32;
                for r in &self.ripples {
                    let age = t - r.start_t;
                    if age < 0.0 {
                        continue;
                    }
                    let dx = x - r.x;
                    let dy = y - r.y;
                    let kk = ((dx * dx + dy * dy).sqrt() - age * 170.0) / 22.0;
                    sum += (-kk * kk).exp() * (-age * 0.5).exp();
                }
                sum * 1.2
            }
            BraillePattern::Aurora
            | BraillePattern::Rain
            | BraillePattern::Lava
            | BraillePattern::Stars => {
                unimplemented!("row-shaded patterns have no reference sampler")
            }
        }
    }

    /// Reference single-dot sampler, kept for tests verifying parity with the fast pass.
    #[cfg(test)]
    fn sample(&self, w: f32, h: f32, x: f32, y: f32, gx: usize, gy: usize) -> Option<u8> {
        let mut v = self.field_value(w, h, x, y);
        match self.mask {
            BrailleMask::Center => {
                let dx = (x - w * 0.5) / (w * 0.5).max(1.0);
                let dy = (y - h * 0.5) / (h * 0.5).max(1.0);
                let m = ((dx * dx + dy * dy).sqrt() - 0.32) / 0.45;
                v *= m.clamp(0.0, 1.0);
            }
            BrailleMask::Edges => {
                let ex = x.min(w - x) / 120.0;
                let ey = y.min(h - y) / 80.0;
                v *= (1.0 - ex.min(ey)).clamp(0.0, 1.0);
            }
            BrailleMask::None => {}
        }
        v *= 0.35 + self.density * 1.3;

        let l = self.pointer_glow(x, y);
        let mut sig = 0.0_f32;
        if l > v {
            v = l;
            sig = l;
        }

        let threshold = BAYER_THRESH[(gy & 3) * 4 + (gx & 3)];
        if v <= threshold {
            return None;
        }
        Some(classify_level(v, sig))
    }

    /// Fills `out` with every lit dot of a `w` x `h` logical field drawn at `scale`,
    /// reusing `geo_slot` across frames of the same size/mask.
    #[allow(clippy::too_many_arguments)]
    fn lit_dots_with_geo(
        &self,
        w: f32,
        h: f32,
        scale: f32,
        geom: DeviceGeometry,
        buf_w: u32,
        buf_h: u32,
        geo_slot: &mut Option<GeoCache>,
        out: &mut Vec<LitDot>,
    ) {
        out.clear();
        let geo_key = GeoKey {
            buf_w,
            buf_h,
            scale,
            w,
            h,
            mask: self.mask,
        };
        let geo = match geo_slot {
            Some(existing) if existing.key == geo_key => existing,
            slot => slot.insert(GeoCache::build(geo_key, geom)),
        };

        let n_cols = geo.col_x.len();
        let n_rows = geo.row_y.len();
        if n_cols == 0 || n_rows == 0 {
            return;
        }

        let density_scale = 0.35 + self.density * 1.3;
        let glow_box = self.glow_bounds();

        match self.pattern {
            BraillePattern::Drift | BraillePattern::Still => {
                let t = self.t;
                let t1 = t * 0.35;
                let t2 = t * 0.27;
                let t3 = t * 0.18;
                let (sin_t4, cos_t4) = (t * 0.5).sin_cos();
                let v_scale = (1.7 / 64.0) * density_scale;

                for gx in 0..n_cols {
                    let lx = geo.col_lx[gx];
                    geo.col_sin1[gx] = (lx * 0.011 + t1).sin();
                    let (s3, c3) = (lx * 0.0048 + t3).sin_cos();
                    geo.col_sin3[gx] = s3;
                    geo.col_cos3[gx] = c3;
                }

                for gy in 0..n_rows {
                    let y = geo.row_y[gy];
                    let ly = geo.row_ly[gy];
                    let sin_y = (ly * 0.019 - t2).sin();
                    let (sin_by, cos_by) = (ly * 0.008).sin_cos();
                    let row_off = gy * n_cols;
                    let mask_row = &geo.mask_val[row_off..row_off + n_cols];
                    let rad_sin_row = &geo.radial_sin[row_off..row_off + n_cols];
                    let rad_cos_row = &geo.radial_cos[row_off..row_off + n_cols];
                    let bayer_base = (gy & 3) * 4;
                    let bayer_row = [
                        BAYER_THRESH[bayer_base],
                        BAYER_THRESH[bayer_base + 1],
                        BAYER_THRESH[bayer_base + 2],
                        BAYER_THRESH[bayer_base + 3],
                    ];

                    let row_glow_x = glow_box.and_then(|(min_x, max_x, min_y, max_y)| {
                        (ly >= min_y && ly <= max_y).then_some((min_x, max_x))
                    });

                    if let Some((min_x, max_x)) = row_glow_x {
                        for gx in 0..n_cols {
                            let lx = geo.col_lx[gx];
                            let m = mask_row[gx];
                            let mut v = if m > 0.0 {
                                let a = geo.col_sin1[gx]
                                    + sin_y
                                    + (geo.col_sin3[gx] * cos_by - geo.col_cos3[gx] * sin_by)
                                    + (rad_sin_row[gx] * cos_t4 - rad_cos_row[gx] * sin_t4);
                                let u = a + 4.0;
                                u * u * (m * v_scale)
                            } else {
                                0.0
                            };

                            let mut sig = 0.0_f32;
                            if lx >= min_x && lx <= max_x {
                                let l = self.pointer_glow(lx, ly);
                                if l > v {
                                    v = l;
                                    sig = l;
                                }
                            }
                            if v > bayer_row[gx & 3] {
                                out.push(LitDot {
                                    x: geo.col_x[gx],
                                    y,
                                    gx: gx as u32,
                                    gy: gy as u32,
                                    level: classify_level(v, sig),
                                });
                            }
                        }
                    } else {
                        for gx in 0..n_cols {
                            let m = mask_row[gx];
                            if m <= 0.0 {
                                continue;
                            }
                            let a = geo.col_sin1[gx]
                                + sin_y
                                + (geo.col_sin3[gx] * cos_by - geo.col_cos3[gx] * sin_by)
                                + (rad_sin_row[gx] * cos_t4 - rad_cos_row[gx] * sin_t4);
                            let u = a + 4.0;
                            let v = u * u * (m * v_scale);
                            if v > bayer_row[gx & 3] {
                                let level = if v > 0.9 {
                                    2
                                } else if v > 0.6 {
                                    1
                                } else {
                                    0
                                };
                                out.push(LitDot {
                                    x: geo.col_x[gx],
                                    y,
                                    gx: gx as u32,
                                    gy: gy as u32,
                                    level,
                                });
                            }
                        }
                    }
                }
            }
            BraillePattern::Ripple => {
                // Beyond +-75 px from the ring crest, exp(-(75/22)^2) < 1e-5.
                const RING_HALF_WIDTH: f32 = 75.0;
                let t = self.t;
                let active_ripples: Vec<ActiveRipple> = self
                    .ripples
                    .iter()
                    .filter_map(|r| {
                        let age = t - r.start_t;
                        if age < 0.0 {
                            return None;
                        }
                        let amp = (-age * 0.5).exp() * 1.2 * density_scale;
                        if amp < 1e-4 {
                            return None;
                        }
                        let radius = age * 170.0;
                        let min_r = (radius - RING_HALF_WIDTH).max(0.0);
                        let max_r = radius + RING_HALF_WIDTH;
                        Some(ActiveRipple {
                            x: r.x,
                            y: r.y,
                            radius,
                            amp,
                            max_r,
                            min_r_sq: min_r * min_r,
                            max_r_sq: max_r * max_r,
                        })
                    })
                    .collect();

                if active_ripples.is_empty() && glow_box.is_none() {
                    return;
                }

                for gy in 0..n_rows {
                    let y = geo.row_y[gy];
                    let ly = geo.row_ly[gy];
                    let row_off = gy * n_cols;
                    let mask_row = &geo.mask_val[row_off..row_off + n_cols];
                    let bayer_base = (gy & 3) * 4;
                    let bayer_row = [
                        BAYER_THRESH[bayer_base],
                        BAYER_THRESH[bayer_base + 1],
                        BAYER_THRESH[bayer_base + 2],
                        BAYER_THRESH[bayer_base + 3],
                    ];
                    let row_glow_x = glow_box.and_then(|(min_x, max_x, min_y, max_y)| {
                        (ly >= min_y && ly <= max_y).then_some((min_x, max_x))
                    });
                    let row_has_ripple = active_ripples.iter().any(|r| (ly - r.y).abs() <= r.max_r);
                    if !row_has_ripple && row_glow_x.is_none() {
                        continue;
                    }

                    for gx in 0..n_cols {
                        let lx = geo.col_lx[gx];
                        let m = mask_row[gx];
                        let mut v = 0.0_f32;
                        if row_has_ripple && m > 0.0 {
                            let mut sum = 0.0_f32;
                            for r in &active_ripples {
                                let dx = lx - r.x;
                                let dy = ly - r.y;
                                if dx.abs() > r.max_r || dy.abs() > r.max_r {
                                    continue;
                                }
                                let d2 = dx * dx + dy * dy;
                                if d2 < r.min_r_sq || d2 > r.max_r_sq {
                                    continue;
                                }
                                let kk = (d2.sqrt() - r.radius) * (1.0 / 22.0);
                                sum += (-kk * kk).exp() * r.amp;
                            }
                            v = sum * m;
                        }

                        let mut sig = 0.0_f32;
                        if let Some((min_x, max_x)) = row_glow_x
                            && lx >= min_x
                            && lx <= max_x
                        {
                            let l = self.pointer_glow(lx, ly);
                            if l > v {
                                v = l;
                                sig = l;
                            }
                        }

                        if v > bayer_row[gx & 3] {
                            out.push(LitDot {
                                x: geo.col_x[gx],
                                y,
                                gx: gx as u32,
                                gy: gy as u32,
                                level: classify_level(v, sig),
                            });
                        }
                    }
                }
            }
            BraillePattern::Aurora
            | BraillePattern::Rain
            | BraillePattern::Lava
            | BraillePattern::Stars => {
                let Some(shader) = RowShader::new(self.pattern, self.t, w, h) else {
                    return;
                };
                shader.columns(&geo.col_lx, &mut geo.col_terms);
                let dithered = shader.dithered();
                for gy in 0..n_rows {
                    let ly = geo.row_ly[gy];
                    let row_off = gy * n_cols;
                    let mask_row = &geo.mask_val[row_off..row_off + n_cols];
                    let row_glow_x = glow_box.and_then(|(min_x, max_x, min_y, max_y)| {
                        (ly >= min_y && ly <= max_y).then_some((min_x, max_x))
                    });
                    let any = shader.row(
                        gy,
                        ly,
                        &geo.col_lx,
                        &geo.col_terms,
                        mask_row,
                        &mut geo.row_vals,
                    );
                    if !any && row_glow_x.is_none() {
                        continue;
                    }

                    let bayer_base = (gy & 3) * 4;
                    let bayer_row = [
                        BAYER_THRESH[bayer_base],
                        BAYER_THRESH[bayer_base + 1],
                        BAYER_THRESH[bayer_base + 2],
                        BAYER_THRESH[bayer_base + 3],
                    ];
                    let y = geo.row_y[gy];
                    for gx in 0..n_cols {
                        let mut v = geo.row_vals[gx] * mask_row[gx] * density_scale;
                        let mut threshold = if dithered {
                            bayer_row[gx & 3]
                        } else {
                            FLAT_THRESH
                        };
                        let mut sig = 0.0_f32;
                        if let Some((min_x, max_x)) = row_glow_x {
                            let lx = geo.col_lx[gx];
                            if lx >= min_x && lx <= max_x {
                                let l = self.pointer_glow(lx, ly);
                                if l > v {
                                    // The lens is always dithered, so it stays soft-edged.
                                    v = l;
                                    sig = l;
                                    threshold = bayer_row[gx & 3];
                                }
                            }
                        }
                        if v > threshold {
                            out.push(LitDot {
                                x: geo.col_x[gx],
                                y,
                                gx: gx as u32,
                                gy: gy as u32,
                                level: classify_level(v, sig),
                            });
                        }
                    }
                }
            }
        }
    }

    /// Fills `out` with every lit dot of a `w` x `h` logical field drawn at `scale`.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn lit_dots(
        &self,
        w: f32,
        h: f32,
        scale: f32,
        geom: DeviceGeometry,
        buf_w: u32,
        buf_h: u32,
        out: &mut Vec<LitDot>,
    ) {
        self.lit_dots_with_geo(w, h, scale, geom, buf_w, buf_h, &mut None, out);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GridKey {
    scale: f32,
    theme: ThemeMode,
}

struct CachedTile {
    key: GridKey,
    tile_w: u32,
    tile_h: u32,
    image: Arc<RenderImage>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LitKey {
    generation: u64,
    grid: GridKey,
    buf_w: u32,
    buf_h: u32,
    w: f32,
    h: f32,
    density: f32,
    pattern: BraillePattern,
    mask: BrailleMask,
}

/// Rasterized lit-dot blocks, by block key, for one scale factor and theme.
struct BlockSprites {
    key: GridKey,
    images: HashMap<u64, Arc<RenderImage>>,
}

/// Paint-side cache, shared between the entity and its canvas closure.
#[derive(Default)]
struct FieldCache {
    /// One small repeating unlit-dot tile, uploaded once per scale factor / theme.
    grid: Option<CachedTile>,
    /// Precomputed dot axes, radial wave trig, and mask weights (rebuilt on resize).
    geo: Option<GeoCache>,
    /// Scratch list of lit dots, reused across frames.
    dots: Vec<LitDot>,
    /// Lit blocks for the current field state; reused for repaints that change nothing
    /// in the field (hover elsewhere, other views notifying).
    lit: Option<(LitKey, Vec<LitBlock>)>,
    sprites: Option<BlockSprites>,
}

fn rgb8(color: Hsla) -> [u8; 3] {
    let c: Rgba = color.into();
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [q(c.r), q(c.g), q(c.b)]
}

/// BGRA with straight alpha, the layout GPUI's sprite shader samples.
fn bgra8(color: Hsla) -> [u8; 4] {
    let [r, g, b] = rgb8(color);
    let c: Rgba = color.into();
    [b, g, r, (c.a.clamp(0.0, 1.0) * 255.0).round() as u8]
}

/// Lit dots are drawn over the resting grid, so their alpha is reduced to land on the
/// spec's opacity after compositing over the unlit dot underneath.
fn over_unlit(alpha: f32) -> f32 {
    ((alpha - ALPHA_UNLIT) / (1.0 - ALPHA_UNLIT)).clamp(0.0, 1.0)
}

fn lit_colors(theme: &FilamentTheme) -> [Hsla; 6] {
    [
        theme.dot.opacity(over_unlit(ALPHA_LIT[0])),
        theme.dot.opacity(over_unlit(ALPHA_LIT[1])),
        theme.dot.opacity(over_unlit(ALPHA_LIT[2])),
        theme.sig.opacity(over_unlit(ALPHA_SIG[0])),
        theme.sig.opacity(over_unlit(ALPHA_SIG[1])),
        theme.sig.opacity(over_unlit(ALPHA_SIG[2])),
    ]
}

fn paint_field(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cache: &RefCell<FieldCache>,
    frame: &FieldFrame,
    generation: u64,
    theme_mode: ThemeMode,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 4.0 || h <= 4.0 {
        return;
    }
    let scale = sanitize_scale(window.scale_factor());
    let geom = DeviceGeometry::for_scale(scale);

    // Work in whole device pixels and paint at exactly the tile's size, so textures
    // map 1:1 onto the screen and are never resampled.
    let ox = (f32::from(bounds.origin.x) * scale).round();
    let oy = (f32::from(bounds.origin.y) * scale).round();
    let buf_w = (w * scale).ceil() as u32;
    let buf_h = (h * scale).ceil() as u32;
    let grid_key = GridKey {
        scale,
        theme: theme_mode,
    };
    let theme = FilamentTheme::from_mode(theme_mode);
    let mut cache = cache.borrow_mut();

    if cache.grid.as_ref().map(|t| t.key) != Some(grid_key) {
        let (tile_w, tile_h) = geom.tile_size();
        let alpha = (ALPHA_UNLIT * 255.0).round() as u8;
        let (img_w, img_h, raw) =
            rasterize_unlit_tile(tile_w, tile_h, geom, rgb8(theme.dot), alpha);
        if let Some(img) = RgbaImage::from_raw(img_w, img_h, raw) {
            let image = Arc::new(RenderImage::new(smallvec![Frame::new(img)]));
            if let Some(old) = cache.grid.replace(CachedTile {
                key: grid_key,
                tile_w,
                tile_h,
                image,
            }) {
                let _ = window.drop_image(old.image);
            }
        }
    }
    if let Some(tile) = &cache.grid {
        // Stamp the small repeating tile inside one layer (same draw order & texture id,
        // so GPUI batches all tiles into one GPU draw call). The outer div clips edges.
        let img_w = tile.tile_w + 2 * TILE_PAD;
        let img_h = tile.tile_h + 2 * TILE_PAD;
        let draw_w = px((img_w as f32 - 0.01) / scale);
        let draw_h = px((img_h as f32 - 0.01) / scale);
        let pad = TILE_PAD as f32;
        window.paint_layer(bounds, |window| {
            let mut ty = 0u32;
            while ty < buf_h {
                let mut tx = 0u32;
                while tx < buf_w {
                    let _ = window.paint_image(
                        Bounds {
                            origin: point(
                                px((ox + tx as f32 - pad + 0.01) / scale),
                                px((oy + ty as f32 - pad + 0.01) / scale),
                            ),
                            size: size(draw_w, draw_h),
                        },
                        Corners::default(),
                        tile.image.clone(),
                        0,
                        false,
                    );
                    tx += tile.tile_w;
                }
                ty += tile.tile_h;
            }
        });
    }

    let lit_key = LitKey {
        generation,
        grid: grid_key,
        buf_w,
        buf_h,
        w,
        h,
        density: frame.density,
        pattern: frame.pattern,
        mask: frame.mask,
    };
    let FieldCache {
        geo,
        dots,
        lit,
        sprites,
        ..
    } = &mut *cache;
    if lit.as_ref().map(|(k, _)| *k) != Some(lit_key) {
        let mut blocks = lit.take().map(|(_, b)| b).unwrap_or_default();
        frame.lit_dots_with_geo(w, h, scale, geom, buf_w, buf_h, geo, dots);
        group_into_blocks(dots, geom, &mut blocks);
        *lit = Some((lit_key, blocks));
    }
    let Some((_, blocks)) = lit.as_ref() else {
        return;
    };

    // Sprites are drawn at exactly their device size, like the grid tile above.
    let stale = sprites
        .as_ref()
        .is_some_and(|s| s.key != grid_key || s.images.len() > MAX_BLOCK_SPRITES);
    if stale && let Some(old) = sprites.take() {
        for image in old.images.into_values() {
            let _ = window.drop_image(image);
        }
    }
    let sprites = sprites.get_or_insert_with(|| BlockSprites {
        key: grid_key,
        images: HashMap::new(),
    });
    if blocks.is_empty() {
        return;
    }
    let colors = lit_colors(&theme).map(bgra8);
    let (bw, bh) = block_size(geom);
    let draw_w = px(((bw + 2 * TILE_PAD) as f32 - 0.01) / scale);
    let draw_h = px(((bh + 2 * TILE_PAD) as f32 - 0.01) / scale);
    let pad = TILE_PAD as f32;
    // Blocks do not overlap. One layer gives them a shared draw order, so GPUI's bounds
    // tree is touched once instead of once per sprite.
    window.paint_layer(bounds, |window| {
        for b in blocks {
            let image = sprites.images.entry(b.key).or_insert_with(|| {
                let (img_w, img_h, raw) = rasterize_block(b.key, geom, &colors);
                let img = RgbaImage::from_raw(img_w, img_h, raw)
                    .expect("block raster matches its dimensions");
                Arc::new(RenderImage::new(smallvec![Frame::new(img)]))
            });
            let _ = window.paint_image(
                Bounds {
                    origin: point(
                        px((ox + b.x as f32 - pad + 0.01) / scale),
                        px((oy + b.y as f32 - pad + 0.01) / scale),
                    ),
                    size: size(draw_w, draw_h),
                },
                Corners::default(),
                image.clone(),
                0,
                false,
            );
        }
    });
}

/// Where a [`BrailleField`] shows. The content view renders [`FieldSlot::placeholder`]
/// where the field belongs; the field itself is rendered by an ancestor, underneath the
/// content, and paints at the placeholder's bounds. Animation ticks then re-render only
/// the field and that ancestor, and the content can be a cached view.
#[derive(Clone, Default)]
pub struct FieldSlot(Rc<Cell<Option<Bounds<Pixels>>>>);

impl FieldSlot {
    pub fn get(&self) -> Option<Bounds<Pixels>> {
        self.0.get()
    }

    /// Forgets the placeholder's bounds. Call it at the start of the content's render,
    /// so the field disappears when the content stops rendering the placeholder.
    pub fn clear(&self) {
        self.0.set(None);
    }

    /// An empty element filling its parent that records where the field goes. Anything
    /// the content paints above it covers the field, so leave the area transparent.
    pub fn placeholder(&self) -> impl IntoElement {
        let cell = self.0.clone();
        canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {}).size_full()
    }
}

/// Interactive Bayer-dithered Braille dot field. The resting grid is one cached repeating
/// tile; lit dots are cached block sprites painted in a single layer (see `paint_field`).
/// It paints at its [`FieldSlot`]; render the entity in a full-window layer beneath the
/// content that renders the slot's placeholder.
///
/// Animation ticks are draw-gated one-shot timers: a tick only arms the next one when the
/// window actually draws it, so a hidden or minimized window (which the compositor stops
/// drawing) costs no wakeups. A window that is visible but unfocused keeps animating.
/// Static, Off, or inactive (covered by a dialog, or a conversation open) run no timers.
///
/// With [`BrailleField::cycle_patterns`], an animated field changes to another pattern
/// of [`BraillePattern::ROTATION`], but only while it is out of view.
pub struct BrailleField {
    pub theme_mode: ThemeMode,
    pub pattern: BraillePattern,
    pub mask: BrailleMask,
    /// The mode the field runs in: the one the app chose, held still under
    /// reduced motion ([`BrailleMode::under_reduced_motion`]).
    pub mode: BrailleMode,
    /// The mode the app chose with [`BrailleField::set_mode`].
    chosen_mode: BrailleMode,
    reduced_motion: bool,
    pub active: bool,
    pub density: f32,
    pub speed: f32,
    time: f32,
    pointer: (f32, f32),
    last_trail_pos: (f32, f32),
    hovering: bool,
    lens_intensity: f32,
    trail: Vec<(f32, f32, f32)>,
    ripples: Vec<Ripple>,
    last_auto_ripple: f32,
    cycle: PatternCycle,
    /// Bumped whenever the lit pattern may have changed; keys the lit-block cache.
    generation: u64,
    last_frame_at: Option<Instant>,
    tick_pending: bool,
    /// Pointer input changed the field; the next timer draws it (see `request_frame`).
    repaint_requested: bool,
    tick_task: Option<Task<()>>,
    tick_task_is_idle: bool,
    slot: FieldSlot,
    cache: Rc<RefCell<FieldCache>>,
}

impl BrailleField {
    pub fn new(
        theme_mode: ThemeMode,
        pattern: BraillePattern,
        mask: BrailleMask,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            theme_mode,
            pattern,
            mask,
            mode: BrailleMode::Animated,
            chosen_mode: BrailleMode::Animated,
            reduced_motion: false,
            active: false,
            density: 0.5,
            speed: 1.0,
            time: 12.0,
            pointer: (-10_000.0, -10_000.0),
            last_trail_pos: (-10_000.0, -10_000.0),
            hovering: false,
            lens_intensity: 0.0,
            trail: Vec::new(),
            ripples: Vec::new(),
            last_auto_ripple: 0.0,
            cycle: PatternCycle::default(),
            generation: 0,
            last_frame_at: None,
            tick_pending: false,
            repaint_requested: false,
            tick_task: None,
            tick_task_is_idle: false,
            slot: FieldSlot::default(),
            cache: Rc::new(RefCell::new(FieldCache::default())),
        }
    }

    /// Where this field paints; the content renders its placeholder.
    pub fn slot(&self) -> FieldSlot {
        self.slot.clone()
    }

    /// Returns `true` when the theme changed.
    pub fn set_theme(&mut self, mode: ThemeMode) -> bool {
        if self.theme_mode == mode {
            return false;
        }
        self.theme_mode = mode;
        true
    }

    /// Static and Off stop the animation timer immediately; switching back to Animated
    /// restarts it on the next render (still, under reduced motion). Returns `true`
    /// when the mode the field runs in changed.
    pub fn set_mode(&mut self, mode: BrailleMode) -> bool {
        self.chosen_mode = mode;
        self.run_mode(mode.under_reduced_motion(self.reduced_motion))
    }

    /// Holds an animated field still while motion is reduced, and lets it move
    /// again after. The field follows [`crate::reduced_motion`] on its own when it
    /// renders. Returns `true` when the mode the field runs in changed.
    pub fn set_reduced_motion(&mut self, reduced: bool) -> bool {
        self.reduced_motion = reduced;
        self.run_mode(self.chosen_mode.under_reduced_motion(reduced))
    }

    fn run_mode(&mut self, mode: BrailleMode) -> bool {
        if self.mode == mode {
            return false;
        }
        let was_shown = self.shown();
        self.mode = mode;
        self.hovering = false;
        self.lens_intensity = 0.0;
        self.trail.clear();
        self.visibility_changed(was_shown);
        self.invalidate();
        self.stop_ticking_if_idle();
        true
    }

    /// Deactivating stops the animation timer immediately; reactivating restarts it on
    /// the next render. Returns `true` when `active` changed.
    pub fn set_active(&mut self, active: bool) -> bool {
        if self.active == active {
            return false;
        }
        let was_shown = self.shown();
        self.active = active;
        if !active {
            self.hovering = false;
            self.lens_intensity = 0.0;
            self.trail.clear();
        }
        self.visibility_changed(was_shown);
        self.invalidate();
        self.stop_ticking_if_idle();
        true
    }

    pub fn set_pattern(&mut self, pattern: BraillePattern) {
        self.pattern = pattern;
        if pattern == BraillePattern::Ripple
            && self.ripples.is_empty()
            && let Some(b) = self.slot.get()
        {
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            if w > 0.0 && h > 0.0 {
                self.ripples.push(Ripple {
                    x: w * 0.5,
                    y: h * 0.5,
                    start_t: self.time,
                });
            }
        }
        self.invalidate();
        self.stop_ticking_if_idle();
    }

    /// Rotates through [`BraillePattern::ROTATION`]: an animated field not yet on screen
    /// starts on a random pattern, and moves to a different one when it comes back into
    /// view after being out of view (inactive or Off) for at least `after`. It never
    /// changes on screen, and a Static field keeps its pattern.
    pub fn cycle_patterns(&mut self, after: Duration) {
        self.cycle.after = Some(after);
        if self.mode == BrailleMode::Animated && !self.shown() {
            self.switch_pattern();
        }
    }

    /// Whether the field is on screen (or would be, were the window visible).
    fn shown(&self) -> bool {
        self.active && self.mode != BrailleMode::Off
    }

    /// Records the field leaving or returning to view, and switches patterns if it was
    /// away long enough.
    fn visibility_changed(&mut self, was_shown: bool) {
        let now = Instant::now();
        let shown = self.shown();
        if was_shown && !shown {
            self.cycle.hide(now);
        } else if !was_shown && shown && self.cycle.show(now) && self.mode == BrailleMode::Animated
        {
            self.switch_pattern();
        }
    }

    /// Switches to a random rotation pattern other than the current one, at a random
    /// point in its animation.
    fn switch_pattern(&mut self) {
        let roll = random_u64();
        self.pattern = next_pattern(self.pattern, roll);
        self.time = 12.0 + ((roll >> 32) % 600) as f32;
        self.ripples.clear();
        // Ripple starts its first ring on the next frame.
        self.last_auto_ripple = self.time - RIPPLE_INTERVAL;
        self.invalidate();
        self.stop_ticking_if_idle();
    }

    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Whether the next frame differs from this one without any input.
    fn needs_tick(&self) -> bool {
        self.active
            && self.mode == BrailleMode::Animated
            && (self.pattern != BraillePattern::Still
                || !self.trail.is_empty()
                || (self.hovering && self.lens_intensity < 1.0)
                || (!self.hovering && self.lens_intensity > 0.0))
    }

    /// Whether a frame is wanted: the animation runs, or input changed the field.
    fn needs_frame(&self) -> bool {
        self.needs_tick() || self.repaint_requested
    }

    /// Whether pointer interaction or ripples warrant the full 24 fps cadence.
    fn is_interactive(&self) -> bool {
        self.hovering
            || self.lens_intensity > 0.0
            || !self.trail.is_empty()
            || !self.ripples.is_empty()
    }

    fn frame_interval(&self) -> Duration {
        if self.repaint_requested || self.is_interactive() {
            FRAME_INTERVAL_ACTIVE
        } else {
            FRAME_INTERVAL_IDLE
        }
    }

    fn stop_ticking(&mut self) {
        // Dropping the task cancels its pending timer, so it never wakes again.
        self.tick_task = None;
        self.tick_task_is_idle = false;
        self.tick_pending = false;
        self.repaint_requested = false;
        self.last_frame_at = None;
    }

    fn stop_ticking_if_idle(&mut self) {
        if !self.needs_tick() {
            self.stop_ticking();
        }
    }

    /// If an idle-rate timer is in flight when interaction begins, drop it so the next
    /// render arms a full-rate interactive timer right away.
    fn promote_tick_rate(&mut self) {
        if self.tick_task_is_idle && (self.repaint_requested || self.is_interactive()) {
            self.tick_task = None;
            self.tick_task_is_idle = false;
        }
    }

    /// Arms a single one-shot timer for the next animation frame. Because it does not
    /// re-arm itself until `render()` runs again, GPUI's compositor frame throttling
    /// (Wayland `wl_surface.frame`, X11 visibility, macOS occlusion, Windows minimize)
    /// pauses the animation with zero wakeups whenever the window is hidden.
    fn schedule_next_tick(&mut self, cx: &mut Context<Self>) {
        if self.tick_task.is_some() || !self.needs_frame() {
            return;
        }
        let delay = self.frame_interval();
        self.tick_task_is_idle = delay == FRAME_INTERVAL_IDLE;
        self.tick_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |field, cx| {
                field.tick_task = None;
                field.tick_task_is_idle = false;
                if field.needs_frame() {
                    field.tick_pending = true;
                    cx.notify();
                }
            });
        }));
    }

    fn tick(&mut self, dt: f32) {
        if self.mode == BrailleMode::Animated && self.pattern != BraillePattern::Still {
            self.time += dt * self.speed;
        }
        if self.mode == BrailleMode::Animated
            && self.pattern == BraillePattern::Ripple
            && self.time - self.last_auto_ripple > RIPPLE_INTERVAL
        {
            self.last_auto_ripple = self.time;
            let b = self.slot.get().unwrap_or_default();
            let w = f32::from(b.size.width).max(320.0);
            let h = f32::from(b.size.height).max(240.0);
            let rx = w * (0.2 + 0.6 * ((self.time * 1.37).sin() * 0.5 + 0.5));
            let ry = h * (0.2 + 0.6 * ((self.time * 0.91).cos() * 0.5 + 0.5));
            self.ripples.push(Ripple {
                x: rx,
                y: ry,
                start_t: self.time,
            });
        }
        self.ripples.retain(|r| self.time - r.start_t < 7.0);

        if self.hovering {
            self.lens_intensity = (self.lens_intensity + dt * 3.5).min(1.0);
        } else {
            self.lens_intensity = (self.lens_intensity - dt * 2.2).max(0.0);
        }

        for item in &mut self.trail {
            item.2 -= dt * 2.4;
        }
        self.trail.retain(|item| item.2 > 0.0);
        self.invalidate();
    }

    /// Draws an input's effect with the next animation frame (at most `FRAME_INTERVAL_ACTIVE`
    /// away) instead of right away. Pointer events arrive at up to the display's refresh
    /// rate, and redrawing on each would run the field well past its frame-rate cap.
    fn request_frame(&mut self, cx: &mut Context<Self>) {
        self.invalidate();
        self.repaint_requested = true;
        self.promote_tick_rate();
        self.schedule_next_tick(cx);
    }

    /// The pointer moved; `over` is whether it is over the field (inside the slot and
    /// not under an occluding element).
    fn pointer_moved(&mut self, position: Point<Pixels>, over: bool, cx: &mut Context<Self>) {
        if !over {
            self.pointer_left(cx);
            return;
        }
        if !self.active || self.mode == BrailleMode::Off {
            return;
        }
        let Some(bounds) = self.slot.get() else {
            return;
        };
        let lx = f32::from(position.x - bounds.origin.x);
        let ly = f32::from(position.y - bounds.origin.y);
        self.pointer = (lx, ly);
        self.hovering = true;

        if self.mode == BrailleMode::Static {
            // No motion: the lens is simply on under the pointer, without fade or trail.
            self.lens_intensity = 1.0;
        } else {
            let dx = lx - self.last_trail_pos.0;
            let dy = ly - self.last_trail_pos.1;
            if dx * dx + dy * dy > 144.0 {
                self.trail.push((lx, ly, self.lens_intensity * 0.8));
                self.last_trail_pos = (lx, ly);
                if self.trail.len() > 20 {
                    self.trail.remove(0);
                }
            }
        }
        self.request_frame(cx);
    }

    /// The pointer left the field (or the window).
    fn pointer_left(&mut self, cx: &mut Context<Self>) {
        if !self.hovering {
            return;
        }
        self.hovering = false;
        if self.mode == BrailleMode::Static {
            self.lens_intensity = 0.0;
        }
        self.request_frame(cx);
    }

    fn pointer_pressed(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.active || self.mode == BrailleMode::Off {
            return;
        }
        let Some(bounds) = self.slot.get() else {
            return;
        };
        let lx = f32::from(position.x - bounds.origin.x);
        let ly = f32::from(position.y - bounds.origin.y);
        self.pointer = (lx, ly);
        self.hovering = true;
        self.ripples.push(Ripple {
            x: lx,
            y: ly,
            start_t: self.time,
        });
        self.request_frame(cx);
    }
}

/// Whether `position` is over the field: inside the slot, with nothing that blocks the
/// mouse (a menu, a dialog) above the field's full-window hitbox, and no drag running.
fn pointer_over(
    hitbox: &Hitbox,
    slot: &FieldSlot,
    position: Point<Pixels>,
    window: &Window,
    cx: &App,
) -> bool {
    !cx.has_active_drag()
        && hitbox.is_hovered(window)
        && slot.get().is_some_and(|b| b.contains(&position))
}

/// The field sits beneath the content, whose own listeners may stop mouse events in the
/// bubble phase, so it follows the pointer in the capture phase instead.
fn listen_for_pointer(
    window: &mut Window,
    hitbox: &Hitbox,
    slot: &FieldSlot,
    field: &WeakEntity<BrailleField>,
) {
    window.on_mouse_event({
        let (hitbox, slot, field) = (hitbox.clone(), slot.clone(), field.clone());
        move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let over = pointer_over(&hitbox, &slot, event.position, window, cx);
            let _ = field.update(cx, |field, cx| {
                field.pointer_moved(event.position, over, cx)
            });
        }
    });
    window.on_mouse_event({
        let (hitbox, slot, field) = (hitbox.clone(), slot.clone(), field.clone());
        move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && event.button == MouseButton::Left
                && pointer_over(&hitbox, &slot, event.position, window, cx)
            {
                let _ = field.update(cx, |field, cx| field.pointer_pressed(event.position, cx));
            }
        }
    });
    window.on_mouse_event({
        let field = field.clone();
        move |_: &MouseExitEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                let _ = field.update(cx, |field, cx| field.pointer_left(cx));
            }
        }
    });
}

impl Render for BrailleField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A change of the motion preference redraws every window.
        self.set_reduced_motion(crate::motion::reduced_motion(cx));
        if self.mode == BrailleMode::Off {
            self.stop_ticking();
            return div().id("braille-field-off").into_any_element();
        }

        if self.tick_pending {
            self.tick_pending = false;
            if self.needs_tick() {
                let now = Instant::now();
                let dt = self
                    .last_frame_at
                    .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
                    .unwrap_or(FRAME_SECS_IDLE)
                    .clamp(0.001, MAX_TICK_DT);
                self.last_frame_at = Some(now);
                self.tick(dt);
            }
        } else if self.last_frame_at.is_none() && self.needs_tick() {
            self.last_frame_at = Some(Instant::now());
        }
        // This frame draws whatever input asked for.
        self.repaint_requested = false;
        self.schedule_next_tick(cx);

        let frame = FieldFrame {
            pattern: self.pattern,
            mask: self.mask,
            density: self.density,
            t: self.time,
            pointer: self.pointer,
            lens_intensity: self.lens_intensity,
            trail: self.trail.clone(),
            ripples: self.ripples.clone(),
        };
        let generation = self.generation;
        let theme_mode = self.theme_mode;
        let slot = self.slot.clone();
        let cache = self.cache.clone();
        let field = cx.entity().downgrade();

        // Full-window layer; the slot is read at paint time, after the content (painted
        // later, above) has laid out its placeholder for this frame.
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let Some(bounds) = slot.get() else {
                    return;
                };
                listen_for_pointer(window, &hitbox, &slot, &field);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint_field(bounds, window, &cache, &frame, generation, theme_mode);
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_snaps_to_whole_device_pixels() {
        let g1 = DeviceGeometry::for_scale(1.0);
        assert_eq!(
            g1,
            DeviceGeometry {
                dot: 2,
                pitch: 4,
                gap: 3
            }
        );
        assert_eq!((g1.cell_w(), g1.cell_h()), (11, 19));

        let g2 = DeviceGeometry::for_scale(2.0);
        assert_eq!(
            g2,
            DeviceGeometry {
                dot: 4,
                pitch: 8,
                gap: 6
            }
        );
        assert_eq!((g2.cell_w(), g2.cell_h()), (22, 38));

        for scale in [0.5, 0.8, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0] {
            let g = DeviceGeometry::for_scale(scale);
            assert!(g.dot >= 1, "dot at {scale}");
            assert!(g.pitch > g.dot, "dots must not touch at {scale}");
        }
        // Bad scale factors fall back to 1x instead of producing empty geometry.
        assert_eq!(DeviceGeometry::for_scale(0.0), g1);
        assert_eq!(DeviceGeometry::for_scale(f32::NAN), g1);
    }

    #[test]
    fn dots_tile_the_buffer_on_a_fixed_pitch() {
        let g = DeviceGeometry::for_scale(1.0);
        let mut xs = Vec::new();
        let mut count = 0;
        g.for_each_dot(30, 19, |_, gy, x, _| {
            count += 1;
            if gy == 0 {
                xs.push(x);
            }
        });
        // Cells start every 11px; dots sit at +0 and +4 inside a cell.
        assert_eq!(xs, vec![0, 4, 11, 15, 22, 26]);
        assert_eq!(count, 3 * 8);
    }

    #[test]
    fn unlit_grid_draws_uniform_square_dots() {
        let g = DeviceGeometry::for_scale(1.0);
        let (w, h) = (24u32, 20u32);
        let raw = rasterize_unlit_grid(w, h, g, [0x10, 0x20, 0x30], 23);
        let alpha = |x: u32, y: u32| raw[((y * w + x) * 4 + 3) as usize];
        let bgr = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [raw[i], raw[i + 1], raw[i + 2]]
        };
        // First dot covers (0..2, 0..2), then a 2px gap before the next dot at x = 4.
        for (x, y) in [
            (0, 0),
            (1, 0),
            (0, 1),
            (1, 1),
            (4, 0),
            (11, 0),
            (0, 4),
            (0, 19),
        ] {
            assert_eq!(alpha(x, y), 23, "dot pixel at ({x},{y})");
        }
        for (x, y) in [
            (2, 0),
            (3, 0),
            (6, 0),
            (8, 0),
            (10, 0),
            (0, 2),
            (0, 15),
            (0, 17),
        ] {
            assert_eq!(alpha(x, y), 0, "gap pixel at ({x},{y})");
        }
        assert_eq!(bgr(0, 0), [0x30, 0x20, 0x10]);
    }

    fn frame_with_lens(x: f32, y: f32) -> FieldFrame {
        FieldFrame {
            pattern: BraillePattern::Ripple,
            mask: BrailleMask::None,
            density: 0.5,
            t: 0.0,
            pointer: (x, y),
            lens_intensity: 1.0,
            trail: Vec::new(),
            ripples: Vec::new(),
        }
    }

    #[test]
    fn lit_dots_sit_on_grid_dots_and_follow_the_lens() {
        for scale in [1.0_f32, 1.25, 2.0] {
            let g = DeviceGeometry::for_scale(scale);
            let (w, h) = (300.0_f32, 200.0_f32);
            let (bw, bh) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
            let grid = rasterize_unlit_grid(bw, bh, g, [255, 255, 255], 23);
            let mut dots = Vec::new();
            frame_with_lens(150.0, 100.0).lit_dots(w, h, scale, g, bw, bh, &mut dots);
            assert!(
                dots.iter().any(|d| d.level == 5),
                "lens core is full sig at {scale}x"
            );
            for d in &dots {
                let idx = ((d.y * bw + d.x) * 4 + 3) as usize;
                assert_eq!(grid[idx], 23, "lit dot off the grid at {scale}x");
                let cx = (d.x as f32 + g.dot as f32 * 0.5) / scale;
                let cy = (d.y as f32 + g.dot as f32 * 0.5) / scale;
                assert!((cx - 150.0).hypot(cy - 100.0) < FIELD_LENS);
            }
        }
    }

    /// CPU cost of one animated frame's lit pass: dots, then grouping them into the
    /// block sprites `paint_field` stamps. Run with
    /// `cargo test -p filament-ui --release -- --ignored --nocapture measure_lit_dot_pass`.
    #[test]
    #[ignore]
    fn measure_lit_dot_pass() {
        for (w, h, scale) in [
            (1280.0_f32, 800.0_f32, 1.0_f32),
            (1920.0, 1080.0, 1.0),
            (2560.0, 1440.0, 1.0),
            (1920.0, 1080.0, 2.0),
        ] {
            let g = DeviceGeometry::for_scale(scale);
            let (bw, bh) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
            let mut frame = frame_with_lens(w * 0.5, h * 0.5);
            frame.pattern = BraillePattern::Drift;
            frame.mask = BrailleMask::Center;
            frame.t = 12.0;

            let mut geo = None;
            let mut dots = Vec::new();
            let mut blocks = Vec::new();
            // Warm the resize-cached geometry table once (matches steady-state animation).
            frame.lit_dots_with_geo(w, h, scale, g, bw, bh, &mut geo, &mut dots);

            let n = 60;
            let t0 = std::time::Instant::now();
            for i in 0..n {
                frame.t = 12.0 + i as f32 * 0.084;
                frame.lit_dots_with_geo(w, h, scale, g, bw, bh, &mut geo, &mut dots);
                group_into_blocks(&dots, g, &mut blocks);
            }
            let per_hover = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

            frame.lens_intensity = 0.0;
            let t1 = std::time::Instant::now();
            for i in 0..n {
                frame.t = 12.0 + i as f32 * 0.084;
                frame.lit_dots_with_geo(w, h, scale, g, bw, bh, &mut geo, &mut dots);
                group_into_blocks(&dots, g, &mut blocks);
            }
            let per_idle = t1.elapsed().as_secs_f64() * 1000.0 / n as f64;

            let (tw, th) = g.tile_size();
            println!(
                "{w}x{h} @{scale}x: idle {per_idle:.3} ms/frame, hover {per_hover:.3} ms/frame, {} lit dots in {} sprites (tile {}x{}, {} KB)",
                dots.len(),
                blocks.len(),
                tw,
                th,
                ((tw + 2 * TILE_PAD) * (th + 2 * TILE_PAD) * 4) / 1024,
            );
        }

        // Every rotation pattern at 1920x1080: CPU per frame, and how many distinct block
        // sprites a minute of animation needs (the cache holds `MAX_BLOCK_SPRITES`).
        let (w, h, scale) = (1920.0_f32, 1080.0_f32, 1.0_f32);
        let g = DeviceGeometry::for_scale(scale);
        let (bw, bh) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
        for pattern in BraillePattern::ROTATION {
            let mut frame = frame_with_lens(w * 0.5, h * 0.5);
            frame.pattern = pattern;
            frame.mask = BrailleMask::Center;
            frame.lens_intensity = 0.0;
            let mut geo = None;
            let mut dots = Vec::new();
            let mut blocks = Vec::new();
            let mut keys = std::collections::HashSet::new();
            let (mut lit, mut sprites) = (0usize, 0usize);
            let n = 60 * 12;
            let mut elapsed = Duration::ZERO;
            for i in 0..n {
                frame.t = 40.0 + i as f32 * FRAME_SECS_IDLE;
                frame.ripples = auto_ripples(frame.t, w, h);
                let t0 = std::time::Instant::now();
                frame.lit_dots_with_geo(w, h, scale, g, bw, bh, &mut geo, &mut dots);
                group_into_blocks(&dots, g, &mut blocks);
                elapsed += t0.elapsed();
                keys.extend(blocks.iter().map(|b| b.key));
                lit += dots.len();
                sprites += blocks.len();
            }
            println!(
                "{pattern:?}: {:.3} ms/frame, {} lit dots in {} sprites on average, {} distinct sprites in a minute",
                elapsed.as_secs_f64() * 1000.0 / n as f64,
                lit / n,
                sprites / n,
                keys.len(),
            );
        }
    }

    /// Ripples as `BrailleField::tick` spawns them for the Ripple pattern, up to `t`.
    fn auto_ripples(t: f32, w: f32, h: f32) -> Vec<Ripple> {
        let mut out = vec![Ripple {
            x: w * 0.5,
            y: h * 0.5,
            start_t: 12.0,
        }];
        // `tick` starts a ring on the first frame past the interval.
        let mut at = 12.0 + RIPPLE_INTERVAL + 0.01;
        while at <= t {
            out.push(Ripple {
                x: w * (0.2 + 0.6 * ((at * 1.37).sin() * 0.5 + 0.5)),
                y: h * (0.2 + 0.6 * ((at * 0.91).cos() * 0.5 + 0.5)),
                start_t: at,
            });
            at += RIPPLE_INTERVAL + 0.01;
        }
        out.retain(|r| t - r.start_t < 7.0);
        out
    }

    /// Renders frames of every rotation pattern as PNG contact sheets, to judge how they
    /// look. Run with
    /// `BRAILLE_PREVIEW_DIR=/some/dir cargo test -p filament-ui --release -- --ignored preview_patterns`.
    #[test]
    #[ignore]
    fn preview_patterns() {
        let dir = std::path::PathBuf::from(
            std::env::var("BRAILLE_PREVIEW_DIR").expect("set BRAILLE_PREVIEW_DIR"),
        );
        let theme_mode = match std::env::var("BRAILLE_PREVIEW_THEME").as_deref() {
            Ok("light") => ThemeMode::Light,
            _ => ThemeMode::Dark,
        };
        let theme = FilamentTheme::from_mode(theme_mode);
        let scale: f32 = std::env::var("BRAILLE_PREVIEW_SCALE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1.0);
        let env_f32 = |name: &str, default: f32| {
            std::env::var(name)
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(default)
        };
        let (w, h) = (
            env_f32("BRAILLE_PREVIEW_W", 880.0),
            env_f32("BRAILLE_PREVIEW_H", 560.0),
        );
        let start: f32 = std::env::var("BRAILLE_PREVIEW_T")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(40.0);
        let step: f32 = std::env::var("BRAILLE_PREVIEW_STEP")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1.5);
        let g = DeviceGeometry::for_scale(scale);
        let (bw, bh) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
        let blend = |c: Hsla, a: f32| {
            let [br, bg_, bb] = rgb8(theme.bg);
            let [r, gg, b] = rgb8(c);
            let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * a).round() as u8;
            image::Rgba([mix(br, r), mix(bg_, gg), mix(bb, b), 255])
        };
        let unlit = blend(theme.dot, ALPHA_UNLIT);
        let levels = [
            blend(theme.dot, ALPHA_LIT[0]),
            blend(theme.dot, ALPHA_LIT[1]),
            blend(theme.dot, ALPHA_LIT[2]),
            blend(theme.sig, ALPHA_SIG[0]),
            blend(theme.sig, ALPHA_SIG[1]),
            blend(theme.sig, ALPHA_SIG[2]),
        ];
        let gap = 12u32;
        for pattern in BraillePattern::ROTATION {
            let mut sheet = RgbaImage::from_pixel(
                bw * 2 + gap * 3,
                bh * 2 + gap * 3,
                image::Rgba([60, 60, 60, 255]),
            );
            for i in 0..4u32 {
                let t = start + i as f32 * step;
                let frame = FieldFrame {
                    pattern,
                    mask: BrailleMask::Center,
                    density: 0.5,
                    t,
                    pointer: (-10_000.0, -10_000.0),
                    lens_intensity: 0.0,
                    trail: Vec::new(),
                    ripples: auto_ripples(t, w, h),
                };
                let mut dots = Vec::new();
                frame.lit_dots(w, h, scale, g, bw, bh, &mut dots);
                let (ox, oy) = (gap + (i % 2) * (bw + gap), gap + (i / 2) * (bh + gap));
                for y in 0..bh {
                    for x in 0..bw {
                        sheet.put_pixel(ox + x, oy + y, blend(theme.bg, 0.0));
                    }
                }
                let mut put = |x0: u32, y0: u32, c: image::Rgba<u8>| {
                    for y in y0..(y0 + g.dot).min(bh) {
                        for x in x0..(x0 + g.dot).min(bw) {
                            sheet.put_pixel(ox + x, oy + y, c);
                        }
                    }
                };
                g.for_each_dot(bw, bh, |_, _, x, y| put(x, y, unlit));
                for d in &dots {
                    put(d.x, d.y, levels[d.level as usize]);
                }
            }
            let path = dir.join(format!("{pattern:?}.png").to_lowercase());
            sheet.save(&path).expect("write preview");
            println!("{}", path.display());
        }
    }

    #[test]
    fn fast_lit_dots_match_reference_sampler() {
        let g = DeviceGeometry::for_scale(1.0);
        let (w, h) = (320.0_f32, 220.0_f32);
        let (bw, bh) = (320u32, 220u32);
        let inv = 1.0_f32;
        let half = g.dot as f32 * 0.5;

        let cases = [
            (BraillePattern::Drift, BrailleMask::Center, 0.0, false),
            (BraillePattern::Drift, BrailleMask::Center, 1.0, true),
            (BraillePattern::Drift, BrailleMask::Edges, 0.7, true),
            (BraillePattern::Drift, BrailleMask::None, 0.0, false),
            (BraillePattern::Still, BrailleMask::Center, 0.5, false),
            (BraillePattern::Ripple, BrailleMask::None, 0.8, true),
            (BraillePattern::Ripple, BrailleMask::Center, 0.0, false),
        ];

        for (pattern, mask, lens, has_trail) in cases {
            let mut frame = FieldFrame {
                pattern,
                mask,
                density: 0.5,
                t: 14.3,
                pointer: (160.0, 110.0),
                lens_intensity: lens,
                trail: if has_trail {
                    vec![(120.0, 95.0, 0.6), (140.0, 102.0, 0.4)]
                } else {
                    Vec::new()
                },
                ripples: vec![
                    Ripple {
                        x: 110.0,
                        y: 90.0,
                        start_t: 13.7,
                    },
                    Ripple {
                        x: 240.0,
                        y: 150.0,
                        start_t: 14.1,
                    },
                ],
            };
            let mut geo = None;
            let mut fast = Vec::new();
            frame.lit_dots_with_geo(w, h, 1.0, g, bw, bh, &mut geo, &mut fast);
            fast.sort_by_key(|d| (d.y, d.x));

            let mut reference = Vec::new();
            g.for_each_dot(bw, bh, |gx, gy, x, y| {
                let lx = (x as f32 + half) * inv;
                let ly = (y as f32 + half) * inv;
                if let Some(level) = frame.sample(w, h, lx, ly, gx, gy) {
                    reference.push(LitDot {
                        x,
                        y,
                        gx: gx as u32,
                        gy: gy as u32,
                        level,
                    });
                }
            });
            reference.sort_by_key(|d| (d.y, d.x));

            // Trig angle-addition can differ by ~1e-6 on a dot sitting directly on a
            // Bayer threshold; allow at most a tiny handful of boundary flips.
            let diffs = fast.iter().filter(|d| !reference.contains(d)).count()
                + reference.iter().filter(|d| !fast.contains(d)).count();
            assert!(
                diffs <= 2,
                "fast vs reference diverged by {diffs} dots for ({pattern:?}, {mask:?}, lens={lens})"
            );
            // Also verify GeoCache reuse on a second tick.
            frame.t += 0.084;
            frame.lit_dots_with_geo(w, h, 1.0, g, bw, bh, &mut geo, &mut fast);
            assert!(geo.is_some());
        }
    }

    #[test]
    fn unlit_tile_matches_full_grid_and_has_transparent_border() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let g = DeviceGeometry::for_scale(scale);
            let (tw, th) = g.tile_size();
            assert_eq!(tw % g.cell_w(), 0);
            assert_eq!(th % g.cell_h(), 0);

            let (img_w, img_h, tile) = rasterize_unlit_tile(tw, th, g, [0x10, 0x20, 0x30], 23);
            assert_eq!((img_w, img_h), (tw + 2 * TILE_PAD, th + 2 * TILE_PAD));

            // 1px transparent gutter on all four edges prevents atlas linear-filter bleed.
            let tile_alpha = |x: u32, y: u32| tile[((y * img_w + x) * 4 + 3) as usize];
            for x in 0..img_w {
                assert_eq!(tile_alpha(x, 0), 0);
                assert_eq!(tile_alpha(x, img_h - 1), 0);
            }
            for y in 0..img_h {
                assert_eq!(tile_alpha(0, y), 0);
                assert_eq!(tile_alpha(img_w - 1, y), 0);
            }

            // Interior pixels match rasterize_unlit_grid tiled over a larger buffer.
            let (fw, fh) = (tw + 37, th + 29);
            let full = rasterize_unlit_grid(fw, fh, g, [0x10, 0x20, 0x30], 23);
            for y in 0..fh {
                for x in 0..fw {
                    let fi = ((y * fw + x) * 4) as usize;
                    let tx = (x % tw) + TILE_PAD;
                    let ty = (y % th) + TILE_PAD;
                    let ti = ((ty * img_w + tx) * 4) as usize;
                    assert_eq!(
                        &full[fi..fi + 4],
                        &tile[ti..ti + 4],
                        "mismatch at ({x},{y}) scale {scale}x"
                    );
                }
            }
        }
    }

    /// Decodes blocks back into the dots their sprites draw: (x, y, level) per lit dot.
    fn dots_drawn_by(blocks: &[LitBlock], g: DeviceGeometry) -> Vec<(u32, u32, u8)> {
        let mut out = Vec::new();
        for b in blocks {
            assert_ne!(b.key, 0, "empty blocks are not painted");
            for bit in 0..BLOCK_DOT_COLS * BLOCK_DOT_ROWS {
                let state = (b.key >> (3 * bit)) & 0b111;
                if state == 0 {
                    continue;
                }
                let (col, row) = (bit % BLOCK_DOT_COLS, bit / BLOCK_DOT_COLS);
                let x = b.x + (col / 2) * g.cell_w() + (col % 2) * g.pitch;
                let y = b.y + row * g.pitch;
                out.push((x, y, state as u8 - 1));
            }
        }
        out.sort_unstable();
        out
    }

    #[test]
    fn blocks_draw_exactly_the_lit_dots() {
        for scale in [1.0_f32, 1.25, 2.0] {
            let g = DeviceGeometry::for_scale(scale);
            let (w, h) = (517.0_f32, 333.0_f32);
            let (bw, bh) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
            for (pattern, lens) in [
                (BraillePattern::Drift, 0.0),
                (BraillePattern::Drift, 1.0),
                (BraillePattern::Ripple, 0.7),
                (BraillePattern::Aurora, 0.0),
                (BraillePattern::Rain, 0.5),
                (BraillePattern::Lava, 0.0),
                (BraillePattern::Stars, 1.0),
            ] {
                let mut frame = frame_with_lens(250.0, 160.0);
                frame.pattern = pattern;
                frame.mask = BrailleMask::Center;
                frame.lens_intensity = lens;
                frame.t = 13.1;
                frame.ripples = vec![Ripple {
                    x: 200.0,
                    y: 150.0,
                    start_t: 12.6,
                }];
                frame.trail = vec![(230.0, 150.0, 0.5)];
                let mut dots = Vec::new();
                frame.lit_dots(w, h, scale, g, bw, bh, &mut dots);
                assert!(!dots.is_empty());
                let mut blocks = Vec::new();
                group_into_blocks(&dots, g, &mut blocks);

                let mut expected: Vec<_> = dots.iter().map(|d| (d.x, d.y, d.level)).collect();
                expected.sort_unstable();
                assert_eq!(
                    dots_drawn_by(&blocks, g),
                    expected,
                    "{pattern:?} at {scale}x"
                );
                let mut origins: Vec<_> = blocks.iter().map(|b| (b.x, b.y)).collect();
                origins.sort_unstable();
                origins.dedup();
                assert_eq!(origins.len(), blocks.len(), "one sprite per block");
            }
        }
    }

    #[test]
    fn block_sprite_draws_each_dot_in_its_level_color() {
        let g = DeviceGeometry::for_scale(2.0);
        let colors: [[u8; 4]; 6] = std::array::from_fn(|i| [i as u8, 10, 20, 100 + i as u8]);
        // Every dot lit, cycling through all six levels.
        let key = (0..16u64).fold(0, |k, bit| k | ((bit % 6 + 1) << (3 * bit)));
        let (img_w, img_h, raw) = rasterize_block(key, g, &colors);
        let (bw, bh) = block_size(g);
        assert_eq!((img_w, img_h), (bw + 2 * TILE_PAD, bh + 2 * TILE_PAD));

        let mut painted = 0;
        for y in 0..img_h {
            for x in 0..img_w {
                let i = ((y * img_w + x) * 4) as usize;
                if raw[i + 3] == 0 {
                    continue;
                }
                painted += 1;
                let (lx, ly) = (x - TILE_PAD, y - TILE_PAD);
                let col = if lx >= g.cell_w() {
                    2 + (lx - g.cell_w()) / g.pitch
                } else {
                    lx / g.pitch
                };
                let row = ly / g.pitch;
                let bit = row * BLOCK_DOT_COLS + col;
                assert_eq!(
                    &raw[i..i + 4],
                    &colors[(bit % 6) as usize],
                    "pixel ({x},{y})"
                );
            }
        }
        assert_eq!(painted, 16 * g.dot * g.dot, "16 dots of dot x dot pixels");
    }

    #[test]
    fn rotation_patterns_animate_inside_the_mask() {
        let g = DeviceGeometry::for_scale(1.0);
        let (w, h) = (900.0_f32, 600.0_f32);
        let (bw, bh) = (900u32, 600u32);
        for pattern in BraillePattern::ROTATION {
            let mut frame = frame_with_lens(-10_000.0, -10_000.0);
            frame.pattern = pattern;
            frame.mask = BrailleMask::Center;
            frame.lens_intensity = 0.0;
            // Stars needs a moment with a shooting star in flight to cover its stroke.
            frame.t = 45.4;
            frame.ripples = auto_ripples(frame.t, w, h);
            let mut geo = None;
            let mut first = Vec::new();
            frame.lit_dots_with_geo(w, h, 1.0, g, bw, bh, &mut geo, &mut first);
            assert!(!first.is_empty(), "{pattern:?} lights nothing");

            // Nothing lights where the Center mask is zero, around the empty-state text.
            let half = g.dot as f32 * 0.5;
            for d in &first {
                let dx = (d.x as f32 + half - w * 0.5) / (w * 0.5);
                let dy = (d.y as f32 + half - h * 0.5) / (h * 0.5);
                assert!(
                    (dx * dx + dy * dy).sqrt() > 0.31,
                    "{pattern:?} lit a masked dot at ({}, {})",
                    d.x,
                    d.y
                );
                assert!(d.level <= 2, "{pattern:?} used the signal colour");
            }

            frame.t += 0.5;
            frame.ripples = auto_ripples(frame.t, w, h);
            let mut later = Vec::new();
            frame.lit_dots_with_geo(w, h, 1.0, g, bw, bh, &mut geo, &mut later);
            assert_ne!(first, later, "{pattern:?} is not animated");
        }
    }

    #[test]
    fn pointer_lens_shows_over_row_shaded_patterns() {
        let g = DeviceGeometry::for_scale(1.0);
        for pattern in [BraillePattern::Aurora, BraillePattern::Stars] {
            let mut frame = frame_with_lens(150.0, 100.0);
            frame.pattern = pattern;
            frame.mask = BrailleMask::Center;
            frame.t = 30.0;
            let mut dots = Vec::new();
            frame.lit_dots(300.0, 200.0, 1.0, g, 300, 200, &mut dots);
            assert!(dots.iter().any(|d| d.level == 5), "{pattern:?}");
            // The pattern is masked out at the centre, so the lens is all that lights there.
            let centre = dots.iter().filter(|d| {
                let dx = (d.x as f32 + 1.0 - 150.0) / 150.0;
                let dy = (d.y as f32 + 1.0 - 100.0) / 100.0;
                dx * dx + dy * dy < 0.3 * 0.3
            });
            assert!(centre.clone().count() > 20, "{pattern:?}");
            assert!(centre.into_iter().all(|d| d.level >= 3), "{pattern:?}");
        }
    }

    #[test]
    fn cycle_changes_pattern_only_after_long_enough_out_of_view() {
        let t0 = Instant::now();
        let after = Duration::from_secs(60);

        let mut off = PatternCycle::default();
        off.hide(t0);
        assert!(!off.show(t0 + after * 2), "cycling was never turned on");

        let mut cycle = PatternCycle {
            after: Some(after),
            hidden_since: None,
        };
        assert!(!cycle.show(t0), "never hidden");
        cycle.hide(t0);
        assert!(!cycle.show(t0 + after / 2), "back too soon");
        cycle.hide(t0 + after);
        assert!(cycle.show(t0 + after * 2), "away long enough");
        assert!(!cycle.show(t0 + after * 3), "each absence counts once");

        // Hiding again while already hidden keeps the first time it went away.
        cycle.hide(t0);
        cycle.hide(t0 + after / 2);
        assert!(cycle.show(t0 + after));
    }

    #[test]
    fn next_pattern_always_changes_and_reaches_every_other_pattern() {
        for current in BraillePattern::ROTATION {
            let reached: std::collections::HashSet<_> =
                (0..64).map(|roll| next_pattern(current, roll)).collect();
            assert!(!reached.contains(&current));
            assert_eq!(reached.len(), BraillePattern::ROTATION.len() - 1);
        }
        let from_still: std::collections::HashSet<_> = (0..64)
            .map(|roll| next_pattern(BraillePattern::Still, roll))
            .collect();
        assert_eq!(from_still.len(), BraillePattern::ROTATION.len());
    }

    #[test]
    fn lit_alpha_composites_to_the_spec_levels() {
        for a in ALPHA_LIT {
            let over = over_unlit(a);
            let composite = over + ALPHA_UNLIT * (1.0 - over);
            assert!((composite - a).abs() < 1e-5);
        }
    }

    #[test]
    fn reduced_motion_holds_an_animated_field_still() {
        use BrailleMode::*;
        assert_eq!(Animated.under_reduced_motion(true), Static);
        assert_eq!(Animated.under_reduced_motion(false), Animated);
        for mode in [Static, Off] {
            assert_eq!(mode.under_reduced_motion(true), mode);
            assert_eq!(mode.under_reduced_motion(false), mode);
        }
    }

    #[test]
    fn spinner_moves_one_dot_per_frame_through_the_wrap() {
        let lit = |frame: usize| -> Vec<usize> {
            let a = spinner_alphas(frame);
            (0..SPINNER_FRAME_COUNT)
                .filter(|&i| a[i] > ALPHA_UNLIT)
                .collect()
        };
        let head = |frame: usize| {
            let a = spinner_alphas(frame);
            (0..SPINNER_FRAME_COUNT)
                .find(|&i| a[i] == ALPHA_LIT[2])
                .unwrap()
        };
        for frame in 0..SPINNER_FRAME_COUNT * 2 {
            assert_eq!(lit(frame).len(), 3, "frame {frame}");
            assert_eq!(
                head(frame + 1),
                (head(frame) + 1) % SPINNER_FRAME_COUNT,
                "frame {frame} to the next"
            );
        }
        assert_eq!(spinner_alphas(SPINNER_FRAME_COUNT), spinner_alphas(0));
    }

    #[test]
    fn spinner_path_visits_every_dot_of_the_cell_between_neighbours() {
        let mut seen = SPINNER_PATH.to_vec();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 8);
        for i in 0..SPINNER_FRAME_COUNT {
            let (a, b) = (SPINNER_PATH[i], SPINNER_PATH[(i + 1) % SPINNER_FRAME_COUNT]);
            assert_eq!(a.0.abs_diff(b.0) + a.1.abs_diff(b.1), 1, "{a:?} -> {b:?}");
        }
    }
}
