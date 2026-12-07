//! Background effects: ambient fields that fill the whole sheet behind the
//! foreground. Most are the Braille field's own patterns (Drift, Stars,
//! Aurora, Rain, Lava) frozen at a moment; the rest are new.
//!
//! Backgrounds are sampled in screen space, so rain falls down and an
//! aurora hangs from the top whichever way the foreground is turned.

use crate::field::{Raster, Rng, bayer, fbm, hash32, smoothstep, sq, twinkle, unit};
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Background {
    None,
    #[default]
    Drift,
    Stars,
    Aurora,
    Rain,
    Lava,
    Contours,
    Clouds,
    Glow,
    MilkyWay,
    Grid,
    Flow,
    Cells,
}

/// A background setting that an effect may use; the app only shows the
/// ones the chosen effect reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BgParam {
    Strength,
    Density,
    Scale,
    Moment,
    Seed,
}

impl Background {
    pub const ALL: [Self; 13] = [
        Self::None,
        Self::Drift,
        Self::Stars,
        Self::Aurora,
        Self::Rain,
        Self::Lava,
        Self::Contours,
        Self::Clouds,
        Self::Glow,
        Self::MilkyWay,
        Self::Grid,
        Self::Flow,
        Self::Cells,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Drift => "drift",
            Self::Stars => "stars",
            Self::Aurora => "aurora",
            Self::Rain => "rain",
            Self::Lava => "lava",
            Self::Contours => "contours",
            Self::Clouds => "clouds",
            Self::Glow => "glow",
            Self::MilkyWay => "milkyway",
            Self::Grid => "grid",
            Self::Flow => "flow",
            Self::Cells => "cells",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Drift => "Drift",
            Self::Stars => "Stars",
            Self::Aurora => "Aurora",
            Self::Rain => "Rain",
            Self::Lava => "Lava",
            Self::Contours => "Contours",
            Self::Clouds => "Clouds",
            Self::Glow => "Glow",
            Self::MilkyWay => "Milky Way",
            Self::Grid => "Grid",
            Self::Flow => "Flow",
            Self::Cells => "Cells",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::None => "Only the resting grid behind the foreground",
            Self::Drift => "Slow interference of crossing sine waves",
            Self::Stars => "Sparse twinkling stars, a few of them large",
            Self::Aurora => "Folded curtains of light over their reflection",
            Self::Rain => "Soft streaks falling down the dot columns",
            Self::Lava => "Blobs merging and splitting like a lava lamp",
            Self::Contours => "Topographic lines, every fifth one heavier",
            Self::Clouds => "Drifting halftone cloud cover",
            Self::Glow => "A halftone glow rising from the bottom edge",
            Self::MilkyWay => "A band of star clouds and dust lanes across the sky",
            Self::Grid => "A perspective grid running to the horizon",
            Self::Flow => "Evenly spaced streamlines swirling across the sheet",
            Self::Cells => "Cell walls and the odd nucleus, like tissue under glass",
        }
    }

    /// Whether values are Bayer-dithered (soft fields) or lit at a flat
    /// threshold (thin strokes and points, which dithering breaks up).
    pub fn dithered(self) -> bool {
        !matches!(
            self,
            Self::Stars | Self::Rain | Self::Contours | Self::Grid | Self::Flow | Self::Cells
        )
    }

    pub fn params(self) -> &'static [BgParam] {
        use BgParam::*;
        match self {
            Self::None => &[],
            Self::Drift | Self::Aurora | Self::Lava => &[Strength, Density, Scale, Moment],
            Self::Stars => &[Strength, Density, Moment, Seed],
            Self::Rain => &[Strength, Density, Scale, Moment, Seed],
            Self::Contours | Self::Clouds | Self::Flow | Self::Cells => {
                &[Strength, Density, Scale, Moment, Seed]
            }
            Self::Glow => &[Strength, Scale],
            Self::MilkyWay => &[Strength, Density, Scale, Seed],
            Self::Grid => &[Strength, Density, Scale, Moment],
        }
    }
}

/// Which colour a background is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    #[default]
    Ink,
    Accent,
}

/// Where a background fades out, to leave room for icons or a clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fade {
    #[default]
    None,
    /// Clears the middle, as the field's `BrailleMask::Center` does.
    Vignette,
    Top,
    Bottom,
    Left,
    Right,
}

impl Fade {
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Vignette,
        Self::Top,
        Self::Bottom,
        Self::Left,
        Self::Right,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Vignette => "Vignette",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }

    /// How much of the background shows at `(x, y)` on a `w` x `h` sheet.
    pub fn weight(self, x: f32, y: f32, w: f32, h: f32) -> f32 {
        let (u, v) = (x / w.max(1.0), y / h.max(1.0));
        match self {
            Self::None => 1.0,
            Self::Vignette => {
                let dx = (u - 0.5) * 2.0;
                let dy = (v - 0.5) * 2.0;
                (((dx * dx + dy * dy).sqrt() - 0.32) / 0.45).clamp(0.0, 1.0)
            }
            Self::Top => smoothstep(0.08, 0.7, v),
            Self::Bottom => smoothstep(0.92, 0.3, v),
            Self::Left => smoothstep(0.08, 0.7, u),
            Self::Right => smoothstep(0.92, 0.3, u),
        }
    }
}

/// The background's settings, as a recipe stores them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundSpec {
    pub effect: Background,
    pub tone: Tone,
    /// Overall brightness.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub strength: f32,
    /// How much there is: the field's density for the soft patterns, how
    /// many stars or streaks, how many contour lines, how much cloud.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub density: f32,
    /// Size of the pattern; larger is coarser.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub scale: f32,
    /// The moment the pattern is frozen at, in seconds of its animation.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub moment: f32,
    pub seed: u32,
    pub fade: Fade,
}

impl Default for BackgroundSpec {
    fn default() -> Self {
        Self {
            effect: Background::Drift,
            tone: Tone::Ink,
            strength: 1.0,
            density: 0.35,
            scale: 1.0,
            moment: 11.0,
            seed: 0,
            fade: Fade::None,
        }
    }
}

/// Lava blobs: x angular speed, x phase, y angular speed, y phase, and
/// radius as a fraction of the sheet's geometric-mean side (filament-ui's).
const LAVA_BLOBS: [[f32; 5]; 7] = [
    [0.050, 0.0, 0.110, 1.3, 0.110],
    [0.037, 2.1, 0.083, 4.0, 0.085],
    [0.061, 4.4, 0.127, 2.6, 0.070],
    [0.029, 1.0, 0.071, 5.5, 0.120],
    [0.043, 3.3, 0.097, 0.4, 0.078],
    [0.055, 5.2, 0.061, 3.1, 0.095],
    [0.033, 0.6, 0.139, 1.9, 0.062],
];

/// A background ready to sample on one sheet.
pub(crate) struct PreparedBackground {
    spec: BackgroundSpec,
    w: f32,
    h: f32,
    /// Multiplier the soft patterns apply, as the field's density does.
    density_gain: f32,
    salt: u32,
    lava: [(f32, f32, f32); LAVA_BLOBS.len()],
    /// Flow's lines, traced over the sheet.
    flow: Option<Raster>,
}

impl PreparedBackground {
    pub fn new(spec: &BackgroundSpec, w: f32, h: f32) -> Self {
        let scale = spec.scale.max(0.05);
        let (sw, sh) = (w / scale, h / scale);
        let t = spec.moment;
        let side = (sw * sh).sqrt();
        let lava = LAVA_BLOBS.map(|[wx, px, wy, py, rf]| {
            let r = side * rf;
            (
                sw * (0.5 + 0.38 * (t * wx + px).sin()),
                sh * (0.5 + 0.42 * (t * wy + py).sin()),
                r * r,
            )
        });
        let salt = if spec.seed == 0 {
            0
        } else {
            hash32(spec.seed.wrapping_mul(0x632b_e5ab))
        };
        Self {
            spec: spec.clone(),
            w,
            h,
            density_gain: 0.35 + spec.density.max(0.0) * 1.3,
            salt,
            lava,
            flow: (spec.effect == Background::Flow).then(|| trace_flow(spec, w, h, salt)),
        }
    }

    pub fn dithered(&self) -> bool {
        self.spec.effect.dithered()
    }

    /// The background's value at logical `(x, y)`, on dot `(gx, gy)`,
    /// before strength and fade.
    pub fn sample(&self, x: f32, y: f32, gx: u32, gy: u32) -> f32 {
        let spec = &self.spec;
        let scale = spec.scale.max(0.05);
        let t = spec.moment;
        match spec.effect {
            Background::None => 0.0,
            Background::Drift => drift(x, y, self.w, self.h, t, scale) * self.density_gain,
            Background::Stars => stars(gx, gy, t, spec.density * 2.0, self.salt),
            Background::Aurora => {
                aurora(x / scale, y / scale, gy, t, self.h / scale) * self.density_gain
            }
            Background::Rain => rain(gx, y / scale, t, self.h / scale, spec.density, self.salt),
            Background::Lava => lava(x / scale, y / scale, &self.lava) * self.density_gain,
            Background::Contours => {
                contours(x / scale, y / scale, t, spec.density, self.salt, scale)
            }
            Background::Clouds => clouds(x / scale, y / scale, t, spec.density, self.salt),
            Background::Glow => glow(x, y, self.w, self.h, scale),
            Background::MilkyWay => {
                milky_way(x, y, self.w, self.h, gx, gy, spec.density, scale, self.salt)
            }
            Background::Grid => grid(x, y, self.w, self.h, gx, gy, t, spec.density, scale),
            Background::Flow => self.flow.as_ref().map_or(0.0, |r| r.get(x, y)),
            Background::Cells => cells(x, y, t, spec.density, self.salt, scale),
        }
    }
}

/// The field's Drift pattern; `scale` > 1 stretches it into fewer, larger
/// blobs. Without the density gain.
pub(crate) fn drift(x: f32, y: f32, w: f32, h: f32, t: f32, scale: f32) -> f32 {
    let (x, y) = (x / scale, y / scale);
    let (cx, cy) = (w * 0.3 / scale, h * 0.65 / scale);
    let a = (x * 0.011 + t * 0.35).sin()
        + (y * 0.019 - t * 0.27).sin()
        + ((x * 0.6 - y) * 0.008 + t * 0.18).sin()
        + ((x - cx).hypot(y - cy) * 0.013 - t * 0.5).sin();
    let v = (a + 4.0) / 8.0;
    v * v * 1.7
}

/// The field's Stars pattern: sparse twinkling dots plus a few cross-shaped
/// stars. `density` 1.0 is the field's own count.
pub(crate) fn stars(gx: u32, gy: u32, t: f32, density: f32, salt: u32) -> f32 {
    let mut v = 0.0_f32;
    let cell_row_seed = (gy / 4).wrapping_mul(0xc2b2_ae35) ^ 0x27d4_eb2f ^ salt;
    let cell = hash32(cell_row_seed ^ (gx / 2).wrapping_mul(0x9e37_79b9));
    if cell & 63 == 0 {
        let dx = (gx & 1) as i32 - ((cell >> 6) & 1) as i32;
        let dy = (gy & 3) as i32 - 1 - ((cell >> 7) & 1) as i32;
        let reach = dx.abs() + dy.abs();
        let b = twinkle(t, cell >> 8) * 1.3;
        if reach == 0 {
            v = b;
        } else if reach == 1 {
            v = (b * 0.75 - 0.3).max(0.0);
        }
    }
    let seed = hash32(gy.wrapping_mul(0x85eb_ca6b) ^ gx.wrapping_mul(0x9e37_79b9) ^ salt);
    if ((seed & 1023) as f32) < 64.0 * density {
        let peak = 0.55 + 0.5 * (seed >> 27) as f32 / 31.0;
        v = v.max(twinkle(t, seed >> 10) * peak);
    }
    v
}

/// The field's Aurora: folded curtains hanging from a swaying hem low in
/// the sheet, shimmering with fine rays, over a reflection broken into
/// bands one Braille cell row tall.
fn aurora(lx: f32, ly: f32, gy: u32, t: f32, h: f32) -> f32 {
    let shimmer = (lx * 0.13 + 0.9 * (lx * 0.031 + t * 0.21).sin()).sin();
    let rays = 0.55 + 0.225 * (1.0 + shimmer);
    let hem =
        h * (0.8 + 0.08 * (lx * 0.0035 + t * 0.09).sin() + 0.04 * (lx * 0.009 - t * 0.16).sin());
    let above = hem - ly;
    let env = if above < 0.0 {
        let edge = (1.0 + above / 14.0).max(0.0) * 1.7;
        let k = (1.0 + above / (0.3 * h).max(1.0)).max(0.0);
        let band = ((gy / 4) as f32 * 1.9 - t * 1.3).sin();
        edge.max(k * k * (0.3 + 0.7 * band * band))
    } else {
        let k = (1.0 - above / (hem + 0.35 * h).max(1.0)).max(0.0);
        k * (1.0 + 0.7 / (1.0 + above / 20.0))
    };
    if env <= 0.0 {
        return 0.0;
    }
    let b1 = 2.2 * (ly * 0.009 + t * 0.19).sin() + 0.6 * (ly * 0.021 - t * 0.27).sin();
    let b2 = 1.1 * (ly * 0.0071 - t * 0.23).sin();
    let f1 = 0.5 + 0.5 * (lx * 0.028 + t * 0.05 + b1).sin();
    let f2 = 0.5 + 0.5 * (lx * 0.061 - t * 0.083 + b2).sin();
    (0.15 + 0.85 * f1 * f1 + 0.3 * f2 * f2) * rays * env * 1.35
}

/// The field's Rain: streaks falling down the dot columns, nearer ones
/// faster, longer and brighter. `density` 0.35 lights half the columns.
fn rain(gx: u32, ly: f32, t: f32, h: f32, density: f32, salt: u32) -> f32 {
    let seed = hash32(gx.wrapping_mul(0x9e37_79b9) ^ 0x632b_e5ab ^ salt);
    if unit(seed) >= (density / 0.7).clamp(0.0, 1.0) {
        return 0.0;
    }
    let near = unit(hash32(seed ^ 1));
    let speed = 45.0 + 135.0 * near;
    let tail = 70.0 + 170.0 * near;
    let bright = 0.6 + 0.55 * near;
    let period = h * (1.05 + unit(hash32(seed ^ 2))) + tail;
    let head = (t * speed + period * unit(hash32(seed ^ 3))).rem_euclid(period);
    let mut behind = head - ly;
    if behind < 0.0 {
        behind += period;
    }
    if behind >= tail {
        0.0
    } else if behind < 3.0 {
        bright * 1.25
    } else {
        let q = 1.0 - behind / tail;
        bright * q * (0.4 + 0.6 * q)
    }
}

/// The field's Lava: a soft rim round the iso-surface of a few metaballs,
/// brightening towards their cores.
fn lava(lx: f32, ly: f32, blobs: &[(f32, f32, f32)]) -> f32 {
    let mut f = 0.0_f32;
    for &(bx, by, r2) in blobs {
        f += r2 / (sq(lx - bx) + sq(ly - by) + 1.0);
    }
    if f <= 0.55 {
        return 0.0;
    }
    let edge = ((f - 0.55) * 2.5).min(1.0);
    edge * (0.68 + 0.42 * (1.0 - 1.0 / f).max(0.0))
}

/// The height field the contour lines follow.
fn terrain(x: f32, y: f32, t: f32, salt: u32) -> f32 {
    let p = |i: u32| unit(hash32(salt ^ i.wrapping_mul(0x9e37_79b9))) * 2.0 * PI;
    let drift = t * 0.02;
    0.5 * (x * 0.0041 + p(1) + drift).sin()
        + 0.45 * (y * 0.0053 + p(2) - drift).sin()
        + 0.35 * ((x * 0.8 + y) * 0.0031 + p(3)).sin()
        + 0.3 * ((x - 600.0).hypot(y - 700.0) * 0.0062 + p(4) + drift).sin()
        + 0.6 * fbm(x * 0.0028 + 5.0, y * 0.0028 + 9.0, salt)
}

/// Topographic lines of [`terrain`], of even width wherever the ground is
/// steep or flat. Every fifth line is an index line, drawn heavier.
fn contours(x: f32, y: f32, t: f32, density: f32, salt: u32, scale: f32) -> f32 {
    let levels = 4.0 + density.max(0.0) * 22.0;
    let f = terrain(x, y, t, salt) * levels;
    let e = 1.0;
    let fx = (terrain(x + e, y, t, salt) * levels - f) / e;
    let fy = (terrain(x, y + e, t, salt) * levels - f) / e;
    let grad = fx.hypot(fy).max(1e-4);
    let nearest = f.round();
    // Distance to the line in screen px; lines stay about a dot wide at any scale.
    let d = (f - nearest).abs() / grad * scale;
    let index = (nearest as i32).rem_euclid(5) == 0;
    let half = if index { 2.6 } else { 1.9 };
    if d > half {
        return 0.0;
    }
    if index { 1.0 } else { 0.62 }
}

/// Halftone cloud cover: thresholded fractal noise that thins at its edges.
fn clouds(x: f32, y: f32, t: f32, density: f32, salt: u32) -> f32 {
    let n = fbm(x / 260.0 + t * 0.03, y / 190.0, salt);
    let cover = density.clamp(0.0, 1.0);
    let lo = 0.62 - cover * 0.5;
    smoothstep(lo, lo + 0.32, n) * 1.05
}

/// A broad halftone glow rising from the bottom edge, like a sky after dusk.
fn glow(x: f32, y: f32, w: f32, h: f32, scale: f32) -> f32 {
    let up = (h - y).max(0.0) / (h * 0.55 * scale);
    let across = (x - w * 0.5) / (w * 0.75);
    1.15 * (-(up.powf(1.6)) - across * across).exp()
}

/// The Milky Way: a band of star clouds rising across the sky, split by
/// dark lanes of dust, with stars crowding into it. `density` is how bright
/// the band is and how many stars there are.
#[allow(clippy::too_many_arguments)]
fn milky_way(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    gx: u32,
    gy: u32,
    density: f32,
    scale: f32,
    salt: u32,
) -> f32 {
    let (sa, ca) = (-0.42_f32).sin_cos();
    let (dx, dy) = (x - 0.5 * w, y - 0.5 * h);
    let along = dx * ca + dy * sa;
    // The band wanders a little, and swells towards the middle.
    let wander = 0.2 * h * scale * (fbm(along / (900.0 * scale), 3.7, salt) - 0.5);
    let across = -dx * sa + dy * ca + wander;
    let core = (-sq(along / (0.3 * w))).exp();
    let width = 0.13 * h * scale * (1.0 + 0.6 * core);
    let band = (-sq(across / width)).exp();
    let clouds = fbm(along / (240.0 * scale), across / (80.0 * scale), salt);
    let glow = band * (0.38 + 0.8 * smoothstep(0.3, 0.72, clouds)) * (0.75 + 0.4 * core);
    // Dark lanes, strongest along the middle.
    let lanes = fbm(
        along / (300.0 * scale) + 7.1,
        across / (45.0 * scale) + 2.3,
        salt ^ 0x5a5a,
    );
    let lane = smoothstep(0.5, 0.62, lanes) * (-sq((across - 0.1 * width) / (0.35 * width))).exp();
    let soft = glow * (1.0 - 0.85 * lane) * (0.5 + density.max(0.0));
    let h =
        hash32(gx.wrapping_mul(0x9e37_79b9) ^ gy.wrapping_mul(0x85eb_ca6b) ^ salt ^ 0x3c6e_f372);
    let crowd = (0.004 + 0.08 * band * (1.0 - lane)) * (0.4 + 1.6 * density.max(0.0));
    if unit(h) < crowd { 1.0 } else { soft }
}

/// A floor of grid lines running to a horizon across the middle, each line
/// as wide on screen near and far, thinning out where they crowd at the
/// horizon. `density` is how close the lines are, `scale` how high above
/// the floor it is seen from, and the moment moves along it.
#[allow(clippy::too_many_arguments)]
fn grid(x: f32, y: f32, w: f32, h: f32, gx: u32, gy: u32, t: f32, density: f32, scale: f32) -> f32 {
    let horizon = 0.5 * h;
    let q = y - horizon;
    // Lines are this wide either side, or they slip between dot rows.
    let half = 3.6;
    if q.abs() < half {
        return 0.75;
    }
    if q <= 0.0 {
        return 0.0;
    }
    // Floor coordinates: across, in units of the line spacing, and depth.
    let cam = 0.42 * h * scale;
    let spacing = 0.06 / (0.12 + density.max(0.0));
    let side = (x - 0.5 * w) / q;
    let fx = side / spacing;
    let fz = cam / q / spacing + t * 0.25;
    // Distance to the nearest line of each kind, in screen pixels.
    let grad_x = (1.0 + side * side).sqrt() / (q * spacing);
    let grad_z = cam / (q * q * spacing);
    let dist_x = (fx - fx.round()).abs() / grad_x;
    let dist_z = (fz - fz.round()).abs() / grad_z;
    // Thin each set out where its lines come closer than a few dots.
    let thin = |gap: f32| smoothstep(7.5, 20.0, gap);
    let near = 0.5 + 0.5 * smoothstep(0.0, 0.5 * h, q);
    let keep = |gap: f32| thin(gap) > bayer(gx, gy);
    if (dist_x < half && keep(1.0 / grad_x)) || (dist_z < half && keep(1.0 / grad_z)) {
        near
    } else {
        0.0
    }
}

/// A sheet of cells: the walls where neighbouring cells meet, and a
/// nucleus in some of them. `density` is the share with a nucleus, and the
/// moment shifts the cells a little.
fn cells(x: f32, y: f32, t: f32, density: f32, salt: u32, scale: f32) -> f32 {
    let size = 120.0 * scale;
    let (px, py) = (x / size, y / size);
    let (ix, iy) = (px.floor() as i32, py.floor() as i32);
    let point = |cx: i32, cy: i32| {
        let h = hash32(
            (cx as u32).wrapping_mul(0x9e37_79b9) ^ (cy as u32).wrapping_mul(0x85eb_ca6b) ^ salt,
        );
        let r = |k: u32| unit(hash32(h ^ k));
        let wobble = 0.11;
        (
            cx as f32 + 0.15 + 0.7 * r(1) + wobble * (t * (0.2 + 0.3 * r(3)) + TAU * r(4)).sin(),
            cy as f32 + 0.15 + 0.7 * r(2) + wobble * (t * (0.2 + 0.3 * r(4)) + TAU * r(3)).cos(),
            h,
        )
    };
    let mut best = (f32::MAX, 0.0, 0.0, 0u32);
    for cy in iy - 1..=iy + 1 {
        for cx in ix - 1..=ix + 1 {
            let (sx, sy, h) = point(cx, cy);
            let d = sq(px - sx) + sq(py - sy);
            if d < best.0 {
                best = (d, sx, sy, h);
            }
        }
    }
    let (_, bx, by, bh) = best;
    // The distance to the nearest wall: the nearest of the bisectors
    // between this cell's point and its neighbours'.
    let (nx, ny) = (bx.floor() as i32, by.floor() as i32);
    let mut wall = f32::MAX;
    for cy in ny - 2..=ny + 2 {
        for cx in nx - 2..=nx + 2 {
            let (sx, sy, h) = point(cx, cy);
            if h == bh {
                continue;
            }
            let (ex, ey) = (sx - bx, sy - by);
            let len = ex.hypot(ey).max(1e-4);
            let (mx, my) = ((sx + bx) / 2.0, (sy + by) / 2.0);
            wall = wall.min(((mx - px) * ex + (my - py) * ey) / len);
        }
    }
    if wall * size < 3.4 {
        return 0.62;
    }
    let nucleus = unit(hash32(bh ^ 7)) < density.clamp(0.0, 1.0) * 1.4;
    let off = (sq(px - bx) + sq(py - by)).sqrt() * size;
    if nucleus && off < 9.0 { 1.0 } else { 0.0 }
}

/// Flow lines: streamlines of a swirling field, evenly spaced, each tapering
/// at its ends, traced once over the whole sheet. `density` is how close
/// together they run.
fn trace_flow(spec: &BackgroundSpec, w: f32, h: f32, salt: u32) -> Raster {
    let scale = spec.scale.max(0.05);
    let sep = 26.0 * scale.sqrt() / (0.25 + spec.density.clamp(0.0, 1.0));
    let mut raster = Raster::new(0.0, 0.0, w, h, 2.5);
    // The field's direction on a coarse grid, read between its points.
    let step = 8.0;
    let (fw, fh) = ((w / step) as usize + 2, (h / step) as usize + 2);
    let field: Vec<(f32, f32)> = (0..fw * fh)
        .map(|i| {
            let (x, y) = ((i % fw) as f32 * step, (i / fw) as f32 * step);
            let n = fbm(x / (520.0 * scale), y / (520.0 * scale), salt);
            let a = 4.0 * PI * (n - 0.5) + spec.moment * 0.03;
            (a.cos(), a.sin())
        })
        .collect();
    let dir = |x: f32, y: f32| {
        let (u, v) = (
            (x / step).clamp(0.0, fw as f32 - 1.001),
            (y / step).clamp(0.0, fh as f32 - 1.001),
        );
        let (i, j) = (u as usize, v as usize);
        let (tx, ty) = (u - i as f32, v - j as f32);
        let at = |i: usize, j: usize| field[j * fw + i];
        let lerp =
            |a: (f32, f32), b: (f32, f32), t: f32| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let top = lerp(at(i, j), at(i + 1, j), tx);
        let bottom = lerp(at(i, j + 1), at(i + 1, j + 1), tx);
        let (dx, dy) = lerp(top, bottom, ty);
        let len = dx.hypot(dy).max(1e-4);
        (dx / len, dy / len)
    };
    // Which line, if any, passes near each cell of a grid half the spacing
    // across, so lines stop short of each other.
    let cell = sep * 0.5;
    let (ow, oh) = ((w / cell) as usize + 1, (h / cell) as usize + 1);
    let mut taken = vec![0u32; ow * oh];
    let slot = |x: f32, y: f32| -> Option<(usize, usize)> {
        (x >= 0.0 && y >= 0.0 && x < w && y < h).then(|| ((x / cell) as usize, (y / cell) as usize))
    };
    let blocked = |taken: &[u32], x: f32, y: f32, id: u32| {
        let Some((cx, cy)) = slot(x, y) else {
            return true;
        };
        (cy.saturating_sub(1)..(cy + 2).min(oh)).any(|yy| {
            (cx.saturating_sub(1)..(cx + 2).min(ow)).any(|xx| {
                let t = taken[yy * ow + xx];
                t != 0 && t != id
            })
        })
    };
    let mut rng = Rng::new(salt as u64 ^ 0xf10e);
    let (sw, sh) = ((w / sep) as usize + 1, (h / sep) as usize + 1);
    let mut seeds: Vec<(f32, f32)> = (0..sw * sh)
        .map(|i| {
            (
                ((i % sw) as f32 + rng.range(0.1, 0.9)) * sep,
                ((i / sw) as f32 + rng.range(0.1, 0.9)) * sep,
            )
        })
        .collect();
    for i in (1..seeds.len()).rev() {
        seeds.swap(i, rng.below(i + 1));
    }
    let max_half = 260.0 * scale.sqrt();
    for (n, &(x0, y0)) in seeds.iter().enumerate() {
        let id = n as u32 + 1;
        if blocked(&taken, x0, y0, id) {
            continue;
        }
        let mut line = std::collections::VecDeque::new();
        line.push_back((x0, y0));
        for sign in [1.0, -1.0] {
            let (mut x, mut y) = (x0, y0);
            let mut gone = 0.0;
            while gone < max_half {
                let (dx, dy) = dir(x, y);
                let (nx, ny) = (x + sign * 2.0 * dx, y + sign * 2.0 * dy);
                if blocked(&taken, nx, ny, id) {
                    break;
                }
                (x, y) = (nx, ny);
                gone += 2.0;
                if sign > 0.0 {
                    line.push_back((x, y));
                } else {
                    line.push_front((x, y));
                }
            }
        }
        if line.len() < 20 {
            continue;
        }
        let last = (line.len() - 1) as f32;
        for (k, &(x, y)) in line.iter().enumerate() {
            if let Some((cx, cy)) = slot(x, y) {
                taken[cy * ow + cx] = id;
            }
            let swell = (PI * k as f32 / last).sin();
            raster.stamp(x, y, 2.2 + 1.8 * swell, 0.55 + 0.45 * swell);
        }
    }
    raster
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for b in Background::ALL {
            assert_eq!(Background::from_id(b.id()), Some(b));
        }
    }

    #[test]
    fn every_effect_lights_something() {
        for effect in Background::ALL {
            if effect == Background::None {
                continue;
            }
            let spec = BackgroundSpec {
                effect,
                ..Default::default()
            };
            let bg = PreparedBackground::new(&spec, 1920.0, 1080.0);
            let mut lit = 0;
            for gy in 0..240u32 {
                for gx in 0..360u32 {
                    let (x, y) = (gx as f32 * 5.5, gy as f32 * 4.75);
                    let v = bg.sample(x, y, gx, gy);
                    assert!(v.is_finite() && v >= 0.0, "{effect:?} gave {v}");
                    lit += (v > 0.35) as u32;
                }
            }
            assert!(lit > 100, "{effect:?} lit only {lit} dots");
        }
    }

    #[test]
    fn fades_leave_their_far_side_alone() {
        let (w, h) = (1920.0, 1080.0);
        assert_eq!(Fade::Top.weight(960.0, 0.0, w, h), 0.0);
        assert_eq!(Fade::Top.weight(960.0, h, w, h), 1.0);
        assert_eq!(Fade::Left.weight(0.0, 540.0, w, h), 0.0);
        assert_eq!(Fade::Right.weight(0.0, 540.0, w, h), 1.0);
        assert_eq!(Fade::Vignette.weight(960.0, 540.0, w, h), 0.0);
        assert_eq!(Fade::Vignette.weight(0.0, 0.0, w, h), 1.0);
    }
}
