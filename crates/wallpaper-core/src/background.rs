//! Background effects: ambient fields that fill the whole sheet behind the
//! foreground. Most are the Braille field's own patterns (Drift, Stars,
//! Aurora, Rain, Lava) frozen at a moment; the rest are new.
//!
//! Backgrounds are sampled in screen space, so rain falls down and an
//! aurora hangs from the top whichever way the foreground is turned.

use crate::field::{fbm, hash32, smoothstep, sq, twinkle, unit};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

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
    pub const ALL: [Self; 9] = [
        Self::None,
        Self::Drift,
        Self::Stars,
        Self::Aurora,
        Self::Rain,
        Self::Lava,
        Self::Contours,
        Self::Clouds,
        Self::Glow,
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
        }
    }

    /// Whether values are Bayer-dithered (soft fields) or lit at a flat
    /// threshold (thin strokes and points, which dithering breaks up).
    pub fn dithered(self) -> bool {
        !matches!(self, Self::Stars | Self::Rain | Self::Contours)
    }

    pub fn params(self) -> &'static [BgParam] {
        use BgParam::*;
        match self {
            Self::None => &[],
            Self::Drift | Self::Aurora | Self::Lava => &[Strength, Density, Scale, Moment],
            Self::Stars => &[Strength, Density, Moment, Seed],
            Self::Rain => &[Strength, Density, Scale, Moment, Seed],
            Self::Contours | Self::Clouds => &[Strength, Density, Scale, Moment, Seed],
            Self::Glow => &[Strength, Scale],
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
        Self {
            spec: spec.clone(),
            w,
            h,
            density_gain: 0.35 + spec.density.max(0.0) * 1.3,
            salt: if spec.seed == 0 {
                0
            } else {
                hash32(spec.seed.wrapping_mul(0x632b_e5ab))
            },
            lava,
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
