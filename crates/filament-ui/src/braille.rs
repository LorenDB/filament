use crate::tokens::{FilamentTheme, ThemeMode};
use gpui::{
    Bounds, Context, Corners, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Render,
    RenderImage, Rgba, Task, Window, canvas, div, fill, point, prelude::*, px, size,
};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const BAYER_4X4: [f32; 16] = [
    0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0,
];

// Filament field tokens, in logical pixels.
const FIELD_PITCH: f32 = 4.0;
const FIELD_CELL_GAP: f32 = 3.0;
const FIELD_DOT: f32 = 2.0;
const FIELD_LENS: f32 = 100.0;
const ALPHA_UNLIT: f32 = 0.09;
const ALPHA_LIT: [f32; 3] = [0.32, 0.58, 0.92];
const ALPHA_SIG: [f32; 3] = [0.30, 0.62, 1.0];

/// Animation frame interval (~24 fps, under the `field-fps` cap of 30).
const FRAME_INTERVAL: Duration = Duration::from_millis(42);
const FRAME_SECS: f32 = 0.042;

/// Encodes a `[0.0, 1.0]` progress ratio as Unicode Braille cells (2 steps per cell),
/// matching Filament's `braille.progress()` helper.
pub fn braille_progress(ratio: f32, cells: usize) -> (String, String) {
    let clamped = ratio.clamp(0.0, 1.0);
    let cols = (clamped * (cells * 2) as f32).round() as usize;
    let mut filled = String::new();
    let mut rest = String::new();
    for i in 0..cells {
        let left = i * 2 < cols;
        let right = i * 2 + 1 < cols;
        if left || right {
            let bits = if left { 0x47u32 } else { 0 } + if right { 0xB8u32 } else { 0 };
            if let Some(ch) = char::from_u32(0x2800 + bits) {
                filled.push(ch);
            }
        } else {
            rest.push('⣿');
        }
    }
    (filled, rest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BraillePattern {
    Drift,
    Ripple,
    Still,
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

/// One lit dot: top-left corner in device pixels relative to the field origin, and its
/// colour level (0..=2 ink, 3..=5 sig, by strength).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LitDot {
    x: u32,
    y: u32,
    level: u8,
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
    fn field_value(&self, w: f32, h: f32, x: f32, y: f32) -> f32 {
        let t = self.t;
        match self.pattern {
            BraillePattern::Drift | BraillePattern::Still => {
                let a = (x * 0.011 + t * 0.35).sin()
                    + (y * 0.019 - t * 0.27).sin()
                    + ((x * 0.6 - y) * 0.008 + t * 0.18).sin()
                    + ((x - w * 0.3).hypot(y - h * 0.65) * 0.013 - t * 0.5).sin();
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
                    let kk = ((x - r.x).hypot(y - r.y) - age * 170.0) / 22.0;
                    sum += (-kk * kk).exp() * (-age * 0.5).exp();
                }
                sum * 1.2
            }
        }
    }

    /// Samples the dot centred at logical `(x, y)`; returns its lit level, or `None` when
    /// the dot stays at the resting alpha.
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

        let glow = |px_t: f32, py_t: f32, strength: f32| -> f32 {
            let ddx = x - px_t;
            let ddy = y - py_t;
            if ddx.abs() > FIELD_LENS || ddy.abs() > FIELD_LENS {
                return 0.0;
            }
            let dist = (ddx * ddx + ddy * ddy).sqrt();
            if dist >= FIELD_LENS {
                return 0.0;
            }
            let q = 1.0 - dist / FIELD_LENS;
            q * q * (3.0 - 2.0 * q) * strength
        };
        let mut l = 0.0_f32;
        for &(px_t, py_t, strength) in &self.trail {
            l = l.max(glow(px_t, py_t, strength));
        }
        if self.lens_intensity > 0.01 {
            l = l.max(glow(self.pointer.0, self.pointer.1, self.lens_intensity));
        }
        let mut sig = 0.0_f32;
        if l > v {
            v = l;
            sig = l;
        }

        let threshold = (BAYER_4X4[(gy & 3) * 4 + (gx & 3)] + 0.5) / 16.0;
        if v <= threshold {
            return None;
        }
        Some(if sig > 0.12 {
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
        })
    }

    /// Fills `out` with every lit dot of a `w` x `h` logical field drawn at `scale`.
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
        out.clear();
        let inv = 1.0 / sanitize_scale(scale);
        let half = geom.dot as f32 * 0.5;
        geom.for_each_dot(buf_w, buf_h, |gx, gy, x, y| {
            let lx = (x as f32 + half) * inv;
            let ly = (y as f32 + half) * inv;
            if let Some(level) = self.sample(w, h, lx, ly, gx, gy) {
                out.push(LitDot { x, y, level });
            }
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GridKey {
    buf_w: u32,
    buf_h: u32,
    scale: f32,
    theme: ThemeMode,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LitKey {
    generation: u64,
    grid: GridKey,
    w: f32,
    h: f32,
    density: f32,
    pattern: BraillePattern,
    mask: BrailleMask,
}

/// Paint-side cache, shared between the entity and its canvas closure.
#[derive(Default)]
struct FieldCache {
    /// The unlit dot grid, uploaded once per size / scale factor / theme.
    grid: Option<(GridKey, Arc<RenderImage>)>,
    /// Lit dots for the current field state; reused for repaints that change nothing in
    /// the field (hover elsewhere, other views notifying).
    lit: Option<(LitKey, Vec<LitDot>)>,
}

fn rgb8(color: Hsla) -> [u8; 3] {
    let c: Rgba = color.into();
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [q(c.r), q(c.g), q(c.b)]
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

    // Work in whole device pixels and paint at exactly the buffer's size, so the texture
    // maps 1:1 onto the screen and is never resampled.
    let ox = (f32::from(bounds.origin.x) * scale).round();
    let oy = (f32::from(bounds.origin.y) * scale).round();
    let buf_w = (w * scale).ceil() as u32;
    let buf_h = (h * scale).ceil() as u32;
    let grid_key = GridKey {
        buf_w,
        buf_h,
        scale,
        theme: theme_mode,
    };
    let theme = FilamentTheme::from_mode(theme_mode);
    let mut cache = cache.borrow_mut();

    if cache.grid.as_ref().map(|(k, _)| *k) != Some(grid_key) {
        let alpha = (ALPHA_UNLIT * 255.0).round() as u8;
        let raw = rasterize_unlit_grid(buf_w, buf_h, geom, rgb8(theme.dot), alpha);
        if let Some(img) = RgbaImage::from_raw(buf_w, buf_h, raw) {
            let image = Arc::new(RenderImage::new(smallvec![Frame::new(img)]));
            if let Some((_, old)) = cache.grid.replace((grid_key, image)) {
                let _ = window.drop_image(old);
            }
        }
    }
    if let Some((_, image)) = &cache.grid {
        // paint_image floors the origin and ceils the size in device pixels; nudge both by
        // a hair so float error cannot push them a whole pixel.
        let _ = window.paint_image(
            Bounds {
                origin: point(px((ox + 0.01) / scale), px((oy + 0.01) / scale)),
                size: size(
                    px((buf_w as f32 - 0.01) / scale),
                    px((buf_h as f32 - 0.01) / scale),
                ),
            },
            Corners::default(),
            image.clone(),
            0,
            false,
        );
    }

    let lit_key = LitKey {
        generation,
        grid: grid_key,
        w,
        h,
        density: frame.density,
        pattern: frame.pattern,
        mask: frame.mask,
    };
    if cache.lit.as_ref().map(|(k, _)| *k) != Some(lit_key) {
        let mut dots = cache.lit.take().map(|(_, d)| d).unwrap_or_default();
        frame.lit_dots(w, h, scale, geom, buf_w, buf_h, &mut dots);
        cache.lit = Some((lit_key, dots));
    }

    let colors = lit_colors(&theme);
    let dot = px(geom.dot as f32 / scale);
    if let Some((_, dots)) = &cache.lit {
        if dots.is_empty() {
            return;
        }
        // Lit dots do not overlap. Painted individually, each quad is inserted into
        // GPUI's bounds tree to pick a draw order, and that walk is superlinear in the
        // dot count, so a maximized field stalls the UI thread every frame. One layer
        // gives them a shared order and the tree is touched once.
        window.paint_layer(bounds, |window| {
            for d in dots {
                window.paint_quad(fill(
                    Bounds {
                        origin: point(
                            px((ox + d.x as f32) / scale),
                            px((oy + d.y as f32) / scale),
                        ),
                        size: size(dot, dot),
                    },
                    colors[d.level as usize],
                ));
            }
        });
    }
}

/// Interactive Bayer-dithered Braille dot field. The resting grid is one cached texture;
/// lit dots are device-pixel-aligned quads painted in a single layer (see `paint_field`).
/// The animation timer only runs while the field is active, animated and has something
/// moving; Static and Off modes never wake it.
pub struct BrailleField {
    pub theme_mode: ThemeMode,
    pub pattern: BraillePattern,
    pub mask: BrailleMask,
    pub mode: BrailleMode,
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
    /// Bumped whenever the lit pattern may have changed; keys the lit-dot cache.
    generation: u64,
    tick_task: Option<Task<()>>,
    last_bounds: Rc<Cell<Bounds<Pixels>>>,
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
            generation: 0,
            tick_task: None,
            last_bounds: Rc::new(Cell::new(Bounds::default())),
            cache: Rc::new(RefCell::new(FieldCache::default())),
        }
    }

    pub fn set_theme(&mut self, mode: ThemeMode) {
        self.theme_mode = mode;
    }

    /// Static and Off stop the animation timer immediately; switching back to Animated
    /// restarts it on the next render.
    pub fn set_mode(&mut self, mode: BrailleMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.hovering = false;
        self.lens_intensity = 0.0;
        self.trail.clear();
        self.invalidate();
        self.stop_ticking_if_idle();
    }

    /// Deactivating stops the animation timer immediately; reactivating restarts it on
    /// the next render (callers notify the field after changing it).
    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        if !active {
            self.hovering = false;
            self.lens_intensity = 0.0;
            self.trail.clear();
        }
        self.invalidate();
        self.stop_ticking_if_idle();
    }

    pub fn set_pattern(&mut self, pattern: BraillePattern) {
        self.pattern = pattern;
        if pattern == BraillePattern::Ripple && self.ripples.is_empty() {
            let b = self.last_bounds.get();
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

    fn stop_ticking_if_idle(&mut self) {
        if !self.needs_tick() {
            // Dropping the task cancels its pending timer, so it never wakes again.
            self.tick_task = None;
        }
    }

    fn ensure_ticking(&mut self, cx: &mut Context<Self>) {
        if self.tick_task.is_some() || !self.needs_tick() {
            return;
        }
        self.tick_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FRAME_INTERVAL).await;
                let keep_going = this
                    .update(cx, |field, cx| {
                        if !field.needs_tick() {
                            field.tick_task = None;
                            return false;
                        }
                        field.tick(FRAME_SECS);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, dt: f32) {
        if self.mode == BrailleMode::Animated && self.pattern != BraillePattern::Still {
            self.time += dt * self.speed;
        }
        if self.mode == BrailleMode::Animated
            && self.pattern == BraillePattern::Ripple
            && self.time - self.last_auto_ripple > 2.6
        {
            self.last_auto_ripple = self.time;
            let b = self.last_bounds.get();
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

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.active || self.mode == BrailleMode::Off {
            return;
        }
        let bounds = self.last_bounds.get();
        let lx = f32::from(event.position.x - bounds.origin.x);
        let ly = f32::from(event.position.y - bounds.origin.y);
        self.pointer = (lx, ly);
        self.hovering = true;

        if self.mode == BrailleMode::Static {
            // No motion: the lens is simply on under the pointer, without fade or trail.
            self.lens_intensity = 1.0;
        } else {
            let dx = lx - self.last_trail_pos.0;
            let dy = ly - self.last_trail_pos.1;
            if (dx * dx + dy * dy).sqrt() > 12.0 {
                self.trail.push((lx, ly, self.lens_intensity * 0.8));
                self.last_trail_pos = (lx, ly);
                if self.trail.len() > 20 {
                    self.trail.remove(0);
                }
            }
            self.ensure_ticking(cx);
        }
        self.invalidate();
        cx.notify();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.active || self.mode == BrailleMode::Off {
            return;
        }
        let bounds = self.last_bounds.get();
        let lx = f32::from(event.position.x - bounds.origin.x);
        let ly = f32::from(event.position.y - bounds.origin.y);
        self.pointer = (lx, ly);
        self.hovering = true;
        self.ripples.push(Ripple {
            x: lx,
            y: ly,
            start_t: self.time,
        });
        self.invalidate();
        self.ensure_ticking(cx);
        cx.notify();
    }

    fn on_hover(&mut self, hovered: &bool, _window: &mut Window, cx: &mut Context<Self>) {
        self.hovering = *hovered;
        if self.mode == BrailleMode::Static {
            self.lens_intensity = if *hovered { 1.0 } else { 0.0 };
        }
        self.invalidate();
        self.ensure_ticking(cx);
        cx.notify();
    }
}

impl Render for BrailleField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode == BrailleMode::Off {
            return div().id("braille-field-off").size_full();
        }
        self.ensure_ticking(cx);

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
        let bounds_cell = self.last_bounds.clone();
        let cache = self.cache.clone();

        div()
            .id("braille-field")
            .size_full()
            .overflow_hidden()
            .on_hover(cx.listener(Self::on_hover))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .child(
                canvas(
                    move |bounds, _window, _cx| {
                        bounds_cell.set(bounds);
                    },
                    move |bounds, _, window, _cx| {
                        paint_field(bounds, window, &cache, &frame, generation, theme_mode);
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_snaps_to_whole_device_pixels() {
        let g1 = DeviceGeometry::for_scale(1.0);
        assert_eq!(g1, DeviceGeometry { dot: 2, pitch: 4, gap: 3 });
        assert_eq!((g1.cell_w(), g1.cell_h()), (11, 19));

        let g2 = DeviceGeometry::for_scale(2.0);
        assert_eq!(g2, DeviceGeometry { dot: 4, pitch: 8, gap: 6 });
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
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1), (4, 0), (11, 0), (0, 4), (0, 19)] {
            assert_eq!(alpha(x, y), 23, "dot pixel at ({x},{y})");
        }
        for (x, y) in [(2, 0), (3, 0), (6, 0), (8, 0), (10, 0), (0, 2), (0, 15), (0, 17)] {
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
            assert!(dots.iter().any(|d| d.level == 5), "lens core is full sig at {scale}x");
            for d in &dots {
                let idx = ((d.y * bw + d.x) * 4 + 3) as usize;
                assert_eq!(grid[idx], 23, "lit dot off the grid at {scale}x");
                let cx = (d.x as f32 + g.dot as f32 * 0.5) / scale;
                let cy = (d.y as f32 + g.dot as f32 * 0.5) / scale;
                assert!((cx - 150.0).hypot(cy - 100.0) < FIELD_LENS);
            }
        }
    }

    /// CPU cost of one animated frame's lit-dot pass (quad submission is a single layer;
    /// see `paint_field`). Run with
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
            let mut dots = Vec::new();
            let n = 30;
            let t0 = std::time::Instant::now();
            for _ in 0..n {
                frame.lit_dots(w, h, scale, g, bw, bh, &mut dots);
            }
            let per = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
            println!(
                "{w}x{h} @{scale}x: {per:.3} ms/frame, {} lit dots",
                dots.len()
            );
        }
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
    fn progress_bar_fills_two_steps_per_cell() {
        let (filled, rest) = braille_progress(0.5, 4);
        assert_eq!(filled.chars().count(), 2);
        assert_eq!(rest.chars().count(), 2);
    }
}
