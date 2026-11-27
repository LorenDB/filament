use crate::tokens::ThemeMode;
use gpui::{
    Bounds, Context, Corners, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Render,
    RenderImage, Window, canvas, div, point, prelude::*, px,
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

/// Interactive Bayer-dithered Braille dot field rasterized into a single BGRA texture
/// and drawn as one GPUI image quad. Sleeps cleanly when inactive or set to Static/Off.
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
    last_bounds: Rc<Cell<Bounds<Pixels>>>,
    last_image: Rc<RefCell<Option<Arc<RenderImage>>>>,
}

impl BrailleField {
    pub fn new(
        theme_mode: ThemeMode,
        pattern: BraillePattern,
        mask: BrailleMask,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                // ~24fps when animated; sleeps cheaply doing zero work when inactive/static
                cx.background_executor()
                    .timer(Duration::from_millis(42))
                    .await;
                let keep_going = this
                    .update(cx, |field, cx| {
                        let wants_anim = field.active
                            && (field.mode == BrailleMode::Animated
                                || field.lens_intensity > 0.01
                                || !field.trail.is_empty());
                        if wants_anim {
                            field.tick(0.042);
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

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
            last_bounds: Rc::new(Cell::new(Bounds::default())),
            last_image: Rc::new(RefCell::new(None)),
        }
    }

    pub fn set_theme(&mut self, mode: ThemeMode) {
        self.theme_mode = mode;
    }

    pub fn set_mode(&mut self, mode: BrailleMode) {
        self.mode = mode;
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
        if !active {
            self.hovering = false;
            self.lens_intensity = 0.0;
            self.trail.clear();
        }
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

        let dx = lx - self.last_trail_pos.0;
        let dy = ly - self.last_trail_pos.1;
        if (dx * dx + dy * dy).sqrt() > 12.0 {
            self.trail.push((lx, ly, self.lens_intensity * 0.8));
            self.last_trail_pos = (lx, ly);
            if self.trail.len() > 20 {
                self.trail.remove(0);
            }
        }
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
        cx.notify();
    }

    fn on_hover(&mut self, hovered: &bool, _window: &mut Window, cx: &mut Context<Self>) {
        self.hovering = *hovered;
        cx.notify();
    }

    fn field_value(
        pattern: BraillePattern,
        ripples: &[Ripple],
        t: f32,
        w: f32,
        h: f32,
        x: f32,
        y: f32,
    ) -> f32 {
        match pattern {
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
                for r in ripples {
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
}

impl Render for BrailleField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode == BrailleMode::Off {
            return div().id("braille-field-off").size_full();
        }

        let theme_mode = self.theme_mode;
        let pattern = self.pattern;
        let mask = self.mask;
        let density = self.density;
        let t = self.time;
        let pointer = self.pointer;
        let lens_intensity = self.lens_intensity;
        let trail = self.trail.clone();
        let ripples = self.ripples.clone();
        let bounds_cell = self.last_bounds.clone();
        let last_img_cell = self.last_image.clone();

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
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        if w <= 4.0 || h <= 4.0 {
                            return;
                        }

                        // Rasterize at 1:1 logical pixels (capped cleanly at 960x640 so even 4K is <1ms)
                        let scale = (960.0 / w).min(640.0 / h).min(1.0);
                        let buf_w = (w * scale).round().max(1.0) as u32;
                        let buf_h = (h * scale).round().max(1.0) as u32;

                        // BGRA channel order (matches GPUI RenderImage)
                        let (dot_b, dot_g, dot_r) = match theme_mode {
                            ThemeMode::Dark => (0xe7u8, 0xebu8, 0xecu8),
                            ThemeMode::Light => (0x11u8, 0x11u8, 0x11u8),
                        };
                        let (sig_b, sig_g, sig_r) = match theme_mode {
                            ThemeMode::Dark => (0x37u8, 0x5bu8, 0xffu8),
                            ThemeMode::Light => (0x11u8, 0x32u8, 0xc2u8),
                        };

                        let mut raw = vec![0u8; (buf_w as usize) * (buf_h as usize) * 4];
                        let stride = (buf_w as usize) * 4;

                        // Filament field tokens: pitch=4, cell-gap=3, dot=2, lens=100
                        const P: f32 = 4.0;
                        const G: f32 = 3.0;
                        const D: f32 = 2.0;
                        const CW: f32 = 2.0 * P + G;
                        const CH: f32 = 4.0 * P + G;
                        const LR: f32 = 100.0;

                        let mut j = 0usize;
                        let mut cy = 0.0_f32;
                        while cy < h {
                            let mut i = 0usize;
                            let mut cxx = 0.0_f32;
                            while cxx < w {
                                for b in 0..4usize {
                                    for a in 0..2usize {
                                        let lx = cxx + (a as f32) * P + 1.0;
                                        let ly = cy + (b as f32) * P + 1.0;

                                        let mut v =
                                            Self::field_value(pattern, &ripples, t, w, h, lx, ly);

                                        match mask {
                                            BrailleMask::Center => {
                                                let dx = (lx - w * 0.5) / (w * 0.5).max(1.0);
                                                let dy = (ly - h * 0.5) / (h * 0.5).max(1.0);
                                                let m = ((dx * dx + dy * dy).sqrt() - 0.32) / 0.45;
                                                v *= m.clamp(0.0, 1.0);
                                            }
                                            BrailleMask::Edges => {
                                                let ex = lx.min(w - lx) / 120.0;
                                                let ey = ly.min(h - ly) / 80.0;
                                                v *= (1.0 - ex.min(ey)).clamp(0.0, 1.0);
                                            }
                                            BrailleMask::None => {}
                                        }

                                        v *= 0.35 + density * 1.3;

                                        let mut l = 0.0_f32;
                                        let mut sig = 0.0_f32;
                                        for &(px_t, py_t, strength) in &trail {
                                            let ddx = lx - px_t;
                                            let ddy = ly - py_t;
                                            if ddx.abs() > LR || ddy.abs() > LR {
                                                continue;
                                            }
                                            let dist = (ddx * ddx + ddy * ddy).sqrt();
                                            if dist < LR {
                                                let q = 1.0 - dist / LR;
                                                let w_glow = q * q * (3.0 - 2.0 * q) * strength;
                                                if w_glow > l {
                                                    l = w_glow;
                                                }
                                            }
                                        }
                                        if lens_intensity > 0.01 {
                                            let ddx = lx - pointer.0;
                                            let ddy = ly - pointer.1;
                                            if ddx.abs() <= LR && ddy.abs() <= LR {
                                                let dist = (ddx * ddx + ddy * ddy).sqrt();
                                                if dist < LR {
                                                    let q = 1.0 - dist / LR;
                                                    let w_glow =
                                                        q * q * (3.0 - 2.0 * q) * lens_intensity;
                                                    if w_glow > l {
                                                        l = w_glow;
                                                    }
                                                }
                                            }
                                        }
                                        if l > v {
                                            v = l;
                                            sig = l;
                                        }

                                        let gx = i * 2 + a;
                                        let gy = j * 4 + b;
                                        let threshold =
                                            (BAYER_4X4[(gy & 3) * 4 + (gx & 3)] + 0.5) / 16.0;
                                        let on = v > threshold;

                                        let (cb, cg, cr, ca) = if !on {
                                            (dot_b, dot_g, dot_r, 23u8)
                                        } else if sig > 0.12 {
                                            let a_u8 = if sig > 0.6 {
                                                255u8
                                            } else if sig > 0.3 {
                                                158u8
                                            } else {
                                                77u8
                                            };
                                            (sig_b, sig_g, sig_r, a_u8)
                                        } else {
                                            let a_u8 = if v > 0.9 {
                                                235u8
                                            } else if v > 0.6 {
                                                148u8
                                            } else {
                                                82u8
                                            };
                                            (dot_b, dot_g, dot_r, a_u8)
                                        };

                                        let x0 = ((lx - D * 0.5) * scale).round().max(0.0) as u32;
                                        let y0 = ((ly - D * 0.5) * scale).round().max(0.0) as u32;
                                        let dot_px = (D * scale).round().max(1.0) as u32;
                                        for dy_px in 0..dot_px {
                                            let py = y0 + dy_px;
                                            if py >= buf_h {
                                                break;
                                            }
                                            let row_off = (py as usize) * stride;
                                            for dx_px in 0..dot_px {
                                                let px_i = x0 + dx_px;
                                                if px_i >= buf_w {
                                                    break;
                                                }
                                                let idx = row_off + (px_i as usize) * 4;
                                                raw[idx] = cb;
                                                raw[idx + 1] = cg;
                                                raw[idx + 2] = cr;
                                                raw[idx + 3] = ca;
                                            }
                                        }
                                    }
                                }
                                i += 1;
                                cxx += CW;
                            }
                            j += 1;
                            cy += CH;
                        }

                        if let Some(rgba_img) = RgbaImage::from_raw(buf_w, buf_h, raw) {
                            let render_img =
                                Arc::new(RenderImage::new(smallvec![Frame::new(rgba_img)]));
                            if let Some(prev) = last_img_cell.borrow_mut().replace(render_img.clone())
                            {
                                let _ = window.drop_image(prev);
                            }
                            let _ = window.paint_image(
                                Bounds {
                                    origin: point(bounds.origin.x, bounds.origin.y),
                                    size: bounds.size,
                                },
                                Corners::default(),
                                render_img,
                                0,
                                false,
                            );
                        }
                    },
                )
                .size_full(),
            )
    }
}
