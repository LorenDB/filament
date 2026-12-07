//! Foreground effects: the subject of a wallpaper, drawn over the
//! background.
//!
//! Each is laid out on a design sheet [`SHEET`] logical pixels tall and as
//! wide as the wallpaper (turned a quarter, as tall), and returns what it
//! lights at one dot as [`Layers`]: soft accent and ink values for ordered
//! dithering, crisp strokes lit at a flat threshold, and how much of the
//! background it hides there.

use crate::field::{
    Raster, Rng, SHEET as LH, bayer2, fbm, hash32, smoothstep, sq, unit, value_noise,
};
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

mod sky;
mod traced;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Foreground {
    None,
    Horizon,
    Twist,
    #[default]
    Helix,
    Filament,
    Ripple,
    Splash,
    Threads,
    Ribbon,
    Ridges,
    Orbits,
    Nova,
    Waveform,
    Galaxy,
    Saturn,
    Jupiter,
    Mars,
    Moon,
    Pulsars,
    Attractor,
    Limb,
    BlackHole,
    Comet,
    Tracks,
}

impl Foreground {
    pub const ALL: [Self; 24] = [
        Self::None,
        Self::Horizon,
        Self::Twist,
        Self::Helix,
        Self::Filament,
        Self::Ripple,
        Self::Splash,
        Self::Threads,
        Self::Ribbon,
        Self::Ridges,
        Self::Orbits,
        Self::Nova,
        Self::Waveform,
        Self::Galaxy,
        Self::Saturn,
        Self::Jupiter,
        Self::Mars,
        Self::Moon,
        Self::Pulsars,
        Self::Attractor,
        Self::Limb,
        Self::BlackHole,
        Self::Comet,
        Self::Tracks,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Horizon => "horizon",
            Self::Twist => "twist",
            Self::Helix => "helix",
            Self::Filament => "filament",
            Self::Ripple => "ripple",
            Self::Splash => "splash",
            Self::Threads => "threads",
            Self::Ribbon => "ribbon",
            Self::Ridges => "ridges",
            Self::Orbits => "orbits",
            Self::Nova => "nova",
            Self::Waveform => "waveform",
            Self::Galaxy => "galaxy",
            Self::Saturn => "saturn",
            Self::Jupiter => "jupiter",
            Self::Mars => "mars",
            Self::Moon => "moon",
            Self::Pulsars => "pulsars",
            Self::Attractor => "attractor",
            Self::Limb => "limb",
            Self::BlackHole => "blackhole",
            Self::Comet => "comet",
            Self::Tracks => "tracks",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Horizon => "Horizon",
            Self::Twist => "Twist",
            Self::Helix => "Helix",
            Self::Filament => "Filament",
            Self::Ripple => "Ripple",
            Self::Splash => "Splash",
            Self::Threads => "Threads",
            Self::Ribbon => "Ribbon",
            Self::Ridges => "Ridges",
            Self::Orbits => "Orbits",
            Self::Nova => "Nova",
            Self::Waveform => "Waveform",
            Self::Galaxy => "Galaxy",
            Self::Saturn => "Saturn",
            Self::Jupiter => "Jupiter",
            Self::Mars => "Mars",
            Self::Moon => "Moon",
            Self::Pulsars => "Pulsar map",
            Self::Attractor => "Attractor",
            Self::Limb => "Limb",
            Self::BlackHole => "Black hole",
            Self::Comet => "Comet",
            Self::Tracks => "Tracks",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::None => "Just the background",
            Self::Horizon => "A square sun sets on a hairline horizon over a banded sea",
            Self::Twist => "Three thick strands twist round an S-curve, hot in the middle",
            Self::Helix => "A fine triple helix sweeps across the sheet",
            Self::Filament => "One glowing filament with two companions and a halftone bloom",
            Self::Ripple => "Rings spread across water from a touch, cooling as they travel",
            Self::Splash => "Ripples, with a drop splashing up from the water",
            Self::Threads => "A bundle of fibres pinched at a hot point, splayed at the ends",
            Self::Ribbon => "A wide ribbon twisting in space: accent face, ink back",
            Self::Ridges => "Ridgelines cut crisp silhouettes in a low sky glow",
            Self::Orbits => "Planets on tilted orbits round a square star",
            Self::Nova => "A burst of rays and debris from a hot square core",
            Self::Waveform => "A signal trace and its afterglow over an instrument graticule",
            Self::Galaxy => "A spiral galaxy seen at an angle, its arms broken into clumps",
            Self::Saturn => "Saturn's banded globe and its rings, each shadowing the other",
            Self::Jupiter => "Jupiter's belts and zones, the Great Red Spot, and a moon",
            Self::Mars => "Mars in rust and maroon: dark plains, canyons and volcanoes",
            Self::Moon => "The cratered Moon, gibbous, its seas and terminator",
            Self::Pulsars => "The Voyager record's pulsar map: fourteen periods in binary",
            Self::Attractor => "A strange attractor's orbit, crowding hot where it lingers",
            Self::Limb => "A planet's edge from orbit at sunrise, its cities lit below",
            Self::BlackHole => "A black hole, its disc bent over and under the shadow",
            Self::Comet => "A comet's coma, straight ion tail and curving dust tail",
            Self::Tracks => "Particle tracks in a bubble chamber, curling in its field",
        }
    }

    /// Whether the effect draws anything at random, so its seed matters.
    pub fn seeded(self) -> bool {
        matches!(
            self,
            Self::Threads
                | Self::Ridges
                | Self::Orbits
                | Self::Nova
                | Self::Waveform
                | Self::Galaxy
                | Self::Jupiter
                | Self::Mars
                | Self::Moon
                | Self::Attractor
                | Self::Limb
                | Self::Comet
                | Self::Tracks
        )
    }
}

/// The foreground's settings, as a recipe stores them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ForegroundSpec {
    pub effect: Foreground,
    /// Moves the subject right, in sheet heights.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub x: f32,
    /// Moves the subject down, in sheet heights.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub y: f32,
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub zoom: f32,
    /// Quarter turns clockwise, in degrees: 0, 90, 180 or 270. A turned
    /// subject runs along the wallpaper's height, for portrait screens.
    pub turn: u16,
    /// Turns the subject clockwise by this many degrees, on top of `turn`.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub tilt: f32,
    /// Flips the subject left to right.
    pub mirror: bool,
    /// How much of the subject is drawn in the accent: 0 is all ink, 1 as
    /// designed, 2 all accent.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub warmth: f32,
    pub seed: u32,
}

impl Default for ForegroundSpec {
    fn default() -> Self {
        Self {
            effect: Foreground::Helix,
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
            turn: 0,
            tilt: 0.0,
            mirror: false,
            warmth: 1.0,
            seed: 1,
        }
    }
}

impl ForegroundSpec {
    /// `turn` as a number of quarter turns, 0 to 3.
    pub fn quarter_turns(&self) -> u16 {
        (self.turn / 90) % 4
    }
}

/// What a foreground lights at one dot. Missing layers are zero.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Layers {
    /// Accent, dithered.
    pub sig: f32,
    /// Ink, dithered.
    pub ink: f32,
    /// Accent strokes and points, lit above a flat threshold.
    pub sig_flat: f32,
    /// Ink strokes and points, lit above a flat threshold.
    pub ink_flat: f32,
    /// How much of the background is hidden here, 0 to 1.
    pub occlude: f32,
}

/// One dot, in design-sheet coordinates.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sample {
    pub x: f32,
    pub y: f32,
    /// The design-sheet Braille cell row the dot's cell centre falls in, for
    /// effects banded by cell rows.
    pub row: i32,
    pub gx: u32,
    pub gy: u32,
}

#[derive(Debug, Clone, Copy)]
struct Fiber {
    c: f32,
    b: f32,
    ph: f32,
    fr: f32,
}

#[derive(Debug, Clone, Copy)]
struct Orbit {
    r: f32,
    angle: f32,
    planet: f32,
    belt: bool,
}

#[derive(Debug, Clone, Copy)]
struct Ray {
    angle: f32,
    len: f32,
    bright: f32,
}

/// A foreground ready to sample on one design sheet, with whatever it draws
/// at random already drawn from its seed.
pub(crate) struct PreparedForeground {
    effect: Foreground,
    w: f32,
    seed: u32,
    fibers: Vec<Fiber>,
    ridges: Vec<[f32; 3]>,
    orbits: Vec<Orbit>,
    rays: Vec<Ray>,
    debris: Vec<[f32; 3]>,
    phases: [f32; 4],
    globe: Option<Globe>,
    craters: Vec<Crater>,
    raster: Option<Raster>,
}

impl PreparedForeground {
    pub fn new(spec: &ForegroundSpec, w: f32) -> Self {
        let mut rng = Rng::new(spec.seed as u64 ^ ((spec.effect as u64) << 40));
        let mut fg = Self {
            effect: spec.effect,
            w,
            seed: spec.seed,
            fibers: Vec::new(),
            ridges: Vec::new(),
            orbits: Vec::new(),
            rays: Vec::new(),
            debris: Vec::new(),
            phases: [0.0; 4],
            globe: None,
            craters: Vec::new(),
            raster: None,
        };
        match spec.effect {
            Foreground::Threads => {
                const N: usize = 9;
                fg.fibers = (0..N)
                    .map(|i| Fiber {
                        c: -1.0 + 2.0 * i as f32 / (N - 1) as f32 + rng.range(-0.12, 0.12),
                        b: rng.range(0.55, 1.0),
                        ph: rng.range(0.0, TAU),
                        fr: rng.range(0.9, 1.8),
                    })
                    .collect();
            }
            Foreground::Ridges => {
                fg.ridges = (0..6)
                    .map(|_| {
                        [
                            rng.range(0.0, TAU),
                            rng.range(0.0, TAU),
                            rng.range(0.0, TAU),
                        ]
                    })
                    .collect();
            }
            Foreground::Orbits => {
                let belt = 2 + rng.below(2);
                fg.orbits = (0..5)
                    .map(|k| {
                        let k_f = k as f32;
                        Orbit {
                            r: 165.0 + 112.0 * k_f * (1.0 + 0.12 * k_f),
                            // Keep planets off the narrow ends, where they
                            // would sit on the orbit's next turn.
                            angle: rng.range(0.35, PI - 0.35)
                                + if rng.chance(0.5) { PI } else { 0.0 },
                            planet: if k == belt {
                                0.0
                            } else {
                                rng.range(14.0, 20.0 + 3.0 * k_f)
                            },
                            belt: k == belt,
                        }
                    })
                    .collect();
            }
            Foreground::Nova => {
                const N: usize = 96;
                fg.rays = (0..N)
                    .map(|i| Ray {
                        angle: (i as f32 + rng.range(-0.3, 0.3)) / N as f32 * TAU - PI,
                        len: 90.0 + 620.0 * rng.f32().powf(2.4),
                        bright: if rng.chance(0.2) {
                            1.0
                        } else {
                            rng.range(0.55, 0.85)
                        },
                    })
                    .collect();
                fg.debris = (0..26)
                    .map(|_| {
                        [
                            rng.range(-PI, PI),
                            rng.range(160.0, 720.0),
                            rng.range(3.0, 8.0),
                        ]
                    })
                    .collect();
            }
            Foreground::Waveform | Foreground::Galaxy => {
                fg.phases = std::array::from_fn(|_| rng.range(0.0, TAU));
            }
            Foreground::Saturn => {
                // Lit from the upper left and a little behind the viewer, so
                // the globe's shadow falls across the rings behind it.
                fg.globe = Some(Globe::new(
                    0.6 * w,
                    0.52 * LH,
                    225.0,
                    -0.38,
                    0.45,
                    [-0.5, -0.45, 0.74],
                ));
            }
            Foreground::Jupiter => {
                fg.phases = std::array::from_fn(|_| rng.range(0.0, TAU));
                fg.globe = Some(Globe::new(
                    0.6 * w,
                    0.5 * LH,
                    350.0,
                    0.05,
                    0.05,
                    [-0.4, -0.12, 0.9],
                ));
            }
            Foreground::Mars => {
                fg.phases = std::array::from_fn(|_| rng.range(0.0, TAU));
                fg.globe = Some(Globe::new(
                    0.62 * w,
                    0.5 * LH,
                    330.0,
                    0.3,
                    0.42,
                    [-0.5, -0.3, 0.81],
                ));
            }
            Foreground::Moon => {
                fg.phases = std::array::from_fn(|_| rng.range(0.0, TAU));
                fg.globe = Some(Globe::new(
                    0.62 * w,
                    0.5 * LH,
                    340.0,
                    0.12,
                    0.1,
                    [-0.86, -0.04, 0.5],
                ));
                // Many small craters and a few large ones, over the whole
                // sphere so a seed can turn any face to the viewer.
                fg.craters = (0..260)
                    .map(|_| {
                        let z = rng.range(-1.0, 1.0);
                        let a = rng.range(-PI, PI);
                        let rxy = (1.0 - z * z).sqrt();
                        Crater {
                            c: [rxy * a.cos(), rxy * a.sin(), z],
                            a: 0.03 + 0.17 * rng.f32().powf(3.0),
                        }
                    })
                    .collect();
            }
            Foreground::Attractor => fg.raster = Some(traced::trace_attractor(spec.seed, w)),
            Foreground::Tracks => fg.raster = Some(traced::trace_tracks(spec.seed, w)),
            Foreground::Comet => {
                fg.phases = std::array::from_fn(|_| rng.range(0.0, TAU));
                fg.rays = (0..7)
                    .map(|i| Ray {
                        angle: (i as f32 - 3.0) * 0.02 + rng.range(-0.01, 0.01),
                        len: rng.range(900.0, 1700.0),
                        bright: rng.range(0.65, 1.0),
                    })
                    .collect();
            }
            _ => {}
        }
        fg
    }

    pub fn sample(&self, s: &Sample) -> Layers {
        let w = self.w;
        match self.effect {
            Foreground::None => Layers::default(),
            Foreground::Horizon => horizon(s, w),
            Foreground::Twist => twist(s, w),
            Foreground::Helix => helix(s, w),
            Foreground::Filament => filament(s, w),
            Foreground::Ripple => ripple(s, w),
            Foreground::Splash => splash(s, w),
            Foreground::Threads => threads(s, w, &self.fibers),
            Foreground::Ribbon => ribbon(s, w),
            Foreground::Ridges => ridges(s, w, &self.ridges),
            Foreground::Orbits => orbits(s, w, &self.orbits),
            Foreground::Nova => nova(s, w, &self.rays, &self.debris),
            Foreground::Waveform => waveform(s, w, &self.phases),
            Foreground::Galaxy => galaxy(s, w, &self.phases, self.seed),
            Foreground::Saturn => self
                .globe
                .as_ref()
                .map_or_else(Layers::default, |g| saturn(s, g)),
            Foreground::Jupiter => self
                .globe
                .as_ref()
                .map_or_else(Layers::default, |g| jupiter(s, g, &self.phases, self.seed)),
            Foreground::Mars => self
                .globe
                .as_ref()
                .map_or_else(Layers::default, |g| mars(s, g, &self.phases, self.seed)),
            Foreground::Moon => self.globe.as_ref().map_or_else(Layers::default, |g| {
                moon(s, g, &self.phases, &self.craters, self.seed)
            }),
            Foreground::Pulsars => pulsars(s, w),
            Foreground::Attractor => self
                .raster
                .as_ref()
                .map_or_else(Layers::default, |r| traced::attractor(s, r)),
            Foreground::Limb => sky::limb(s, w, self.seed),
            Foreground::BlackHole => sky::black_hole(s, w),
            Foreground::Comet => sky::comet(s, w, &self.rays, &self.phases),
            Foreground::Tracks => self
                .raster
                .as_ref()
                .map_or_else(Layers::default, |r| traced::tracks(s, r)),
        }
    }
}

/// Lights `v` in the accent or in ink, by whether `heat` beats the dot's
/// decorrelated dither threshold, so hot and cool stipple into each other.
fn split_heat(s: &Sample, v: f32, heat: f32, ink_gain: f32) -> (f32, f32) {
    if heat > bayer2(s.gx, s.gy) * 0.98 {
        (v, 0.0)
    } else {
        (0.0, v * ink_gain)
    }
}

/// A square sun (Filament has no circles) setting on a hairline horizon.
fn horizon(s: &Sample, w: f32) -> Layers {
    let (x, y) = (s.x, s.y);
    let h0 = 0.66 * LH;
    let sx = 0.66 * w;
    let side = 0.24 * LH;
    let sy = h0 - side * 0.62 + side / 2.0; // 62% of it shows above the line
    let sun_lo = 0.8; // brightness at its top edge; full at the line
    let (halo_v, halo_falloff) = (0.5, 70.0);
    let (sky_v, sky_w, sky_h) = (0.5, 820.0, 400.0);
    let band_w = 520.0;
    let (column, column_falloff) = (1.25, 230.0);
    let swell_v = 0.22;

    let row = s.row as f32;
    let (up, down) = (h0 - y, y - h0);
    let dq = (x - sx).abs().max((y - sy).abs()) - side / 2.0;
    let inside = dq <= 0.0;
    // Faint vertical rays, from the Aurora pattern's shimmer.
    let rays = 0.5 + 0.5 * (x * 0.13 + 0.9 * (x * 0.031 + 0.7).sin()).sin();
    let hem = (-up.abs() / 5.0).exp() * (0.25 + 0.85 * (-sq((x - sx) / (band_w * 1.5))).exp());

    if y < h0 {
        let halo = halo_v * (-dq.max(0.0) / halo_falloff).exp() * (0.75 + 0.25 * rays);
        let band_x = (-sq((x - sx) / band_w)).exp();
        let band = 0.55 * band_x * (-up.max(0.0) / 46.0).exp() * (0.7 + 0.3 * rays);
        let glow =
            sky_v * (-sq((x - sx) / sky_w) - sq(up.max(0.0) / sky_h)).exp() * (0.8 + 0.2 * rays);
        let sunv =
            sun_lo + (1.05 - sun_lo) * ((y - (sy - side / 2.0)) / side).clamp(0.0, 1.0).powf(1.2);
        let sky = if inside {
            sunv
        } else {
            halo.max(band).max(hem).max(glow)
        };
        let clear = if y < h0 - 60.0 {
            smoothstep(0.3, 0.04, sky)
        } else {
            0.0
        };
        return Layers {
            sig: sky,
            occlude: 1.0 - clear,
            ..Default::default()
        };
    }

    // The sea: the sun's reflection broken into bands one Braille cell row
    // tall, like the Aurora pattern's light on water.
    let wave = sq((row * 1.9 + 0.6).sin());
    let lap = 0.5 + 0.5 * (x * (0.011 + 0.0005 * row) + row * 1.37).sin();
    let refl_x = (-sq((x - sx) / sky_w)).exp();
    let refl =
        sky_v * 0.9 * refl_x * (-down.max(0.0) / (sky_h * 0.45)).exp() * (0.2 + 0.8 * wave * lap);
    let colw = (side / 2.0) * (1.0 + down.max(0.0) / 300.0);
    let edge = smoothstep(colw, colw * 0.55, (x - sx).abs());
    let rs = unit(hash32(
        (s.row as u32).wrapping_mul(0x9e37_79b9).wrapping_add(77),
    ));
    let glitter = (0.5 + 0.5 * (x * (0.05 + 0.03 * rs) + rs * 40.0).sin()).powf(0.7);
    let col =
        edge * column * (-down.max(0.0) / column_falloff).exp() * (0.1 + 0.9 * glitter * wave);
    let sea = refl.max(col).max(hem);
    let swell =
        (0.5 + 0.5 * (x * 0.006 + row * 0.9 + 1.1 * (x * 0.0021 + row * 0.37).sin()).sin()).powi(3);
    let ink = if sea < 0.1 {
        swell_v * swell * sq((row * 1.9 + 2.2).sin()) * smoothstep(h0 + 6.0, h0 + 60.0, y)
    } else {
        0.0
    };
    Layers {
        sig: sea,
        ink,
        occlude: 1.0,
        ..Default::default()
    }
}

/// Core and glow shape of a braid's strands.
struct BraidShape {
    amp_max: f32,
    core_r: f32,
    glow_r: f32,
    /// Outer edge, how far depth moves it, inner edge, gain, and the
    /// brightness floor behind.
    core: [f32; 5],
    /// Glow exponent and gain.
    glow: [f32; 2],
}

/// Three strands twisting round a gentle S-shaped spine, brighter where in
/// front. Returns the position along the sheet and the strands' value.
fn braid(x: f32, y: f32, w: f32, shape: &BraidShape) -> (f32, f32) {
    let a = w / LH;
    let (t, v) = (x / w, y / LH);
    let spine = 0.56 + 0.27 * (PI * t).cos() + 0.03 * (3.0 * PI * t).sin();
    let dspine = (-0.27 * PI * (PI * t).sin() + 0.09 * PI * (3.0 * PI * t).cos()) / a;
    let s = (PI * t.clamp(0.0, 1.0)).sin();
    let amp = shape.amp_max * (0.3 + 0.7 * s.powf(1.4));
    let damp = shape.amp_max * 0.7 * 1.4 * s.powf(0.4) * PI * (PI * t).cos() / a;
    let phase = TAU * (2.4 * t + 0.7 * t * t);
    let dphase = TAU * (2.4 + 1.4 * t) / a;
    let [outer, outer_depth, inner, core_gain, core_floor] = shape.core;
    let [glow_pow, glow_gain] = shape.glow;
    let mut strand = 0.0;
    for k in 0..3 {
        let ph = phase + k as f32 * TAU / 3.0;
        let yk = spine + amp * ph.sin();
        let dyk = dspine + damp * ph.sin() + amp * ph.cos() * dphase;
        let d = (v - yk).abs() / (1.0 + dyk * dyk).sqrt();
        let depth = ph.cos(); // +1 in front, -1 behind
        let bright = 0.55 + 0.45 * depth;
        let core = smoothstep(
            shape.core_r * (outer + outer_depth * depth),
            shape.core_r * inner,
            d,
        ) * core_gain
            * (core_floor + (1.0 - core_floor) * bright);
        let glow = smoothstep(shape.glow_r, 0.0, d).powf(glow_pow) * glow_gain * bright;
        strand += core.max(glow);
    }
    (t, strand)
}

/// Thick twisting strands, accent where hot, cooling to ink.
fn twist(s: &Sample, w: f32) -> Layers {
    let shape = BraidShape {
        amp_max: 0.075,
        core_r: 0.0042,
        glow_r: 0.07,
        core: [1.6, 0.4, 0.5, 1.3, 0.0],
        glow: [2.0, 0.75],
    };
    let (t, strand) = braid(s.x, s.y, w, &shape);
    let heat = (-sq((t - 0.6) / 0.3)).exp();
    Layers {
        sig: strand * heat,
        ink: strand * (1.0 - heat) * 0.9,
        ..Default::default()
    }
}

/// A fine accent triple helix, cooling to ink at its ends.
fn helix(s: &Sample, w: f32) -> Layers {
    let shape = BraidShape {
        amp_max: 0.085,
        core_r: 0.0045,
        glow_r: 0.055,
        core: [1.7, 0.5, 0.6, 1.4, 0.4],
        glow: [1.6, 0.55],
    };
    let (t, strand) = braid(s.x, s.y, w, &shape);
    let heat = (-sq((t - 0.58) / 0.42)).exp();
    if heat > 0.12 {
        Layers {
            sig: strand * (0.15 + 0.85 * heat),
            ..Default::default()
        }
    } else {
        Layers {
            ink: strand * 0.8,
            ..Default::default()
        }
    }
}

/// One glowing filament and two companions; light adds up and blooms in
/// halftone, and keeps its air clear of the background.
fn filament(s: &Sample, w: f32) -> Layers {
    let (t, ny) = (s.x / w, s.y / LH);
    let spine = 0.60 + 0.25 * (PI * t).cos() + 0.035 * (2.2 * PI * t + 0.5).sin();
    let heat = (-sq((t - 0.62) / 0.36)).exp();
    let strand = |off: f32, inten: f32, wc: f32, wh: f32| {
        let d = (ny - (spine + off)).abs();
        inten * (2.4 * (-sq(d / wc)).exp() + 0.55 * (-d / wh).exp())
    };
    let env = (PI * t.clamp(0.0, 1.0)).sin().powf(1.2);
    let p1 = TAU * (1.35 * t + 0.9 * t * t) + 0.4;
    let p2 = TAU * (2.1 * t + 0.35 * t * t) + 2.6;
    let a1 = 0.070 * (0.25 + 0.75 * env);
    let a2 = 0.045 * (0.25 + 0.75 * env);
    let mut l = strand(0.0, heat, 0.0042, 0.030);
    l += strand(
        a1 * p1.sin(),
        (0.45 + 0.35 * p1.cos()) * heat,
        0.0030,
        0.018,
    );
    l += strand(
        a2 * p2.sin(),
        (0.40 + 0.30 * p2.cos()) * heat,
        0.0026,
        0.014,
    );
    // Bloom round the hottest stretch.
    l += 0.55 * heat.powi(3) * (-sq((ny - spine) / 0.11)).exp();
    Layers {
        sig: 1.0 - (-l * 1.1).exp(),
        occlude: 1.0 - smoothstep(0.03, 0.22, (ny - spine).abs()),
        ..Default::default()
    }
}

/// The Ripple pattern frozen and seen at a low angle: rings round
/// `(sx, sy)` and how hot they are.
fn ripple_rings(x: f32, y: f32, sx: f32, sy: f32) -> (f32, f32) {
    let (squash, gap, decay, lens_r, cool) = (2.6, 105.0, 0.22, 100.0, 700.0);
    let d = (x - sx).hypot((y - sy) * squash);
    let mut rings = 0.0;
    for k in 0..9 {
        let k = k as f32;
        let r = 60.0 + gap * k * (1.0 + 0.04 * k);
        let rw = 13.0 + 2.2 * k;
        rings += (-k * decay).exp() * (-sq((d - r) / rw)).exp();
    }
    let q = (1.0 - d / lens_r).clamp(0.0, 1.0);
    let lens = q * q * (3.0 - 2.0 * q);
    ((rings * 1.15).max(lens * 1.05), smoothstep(cool, 120.0, d))
}

/// Rings spreading across water from a touch, cooling from accent to ink.
fn ripple(s: &Sample, w: f32) -> Layers {
    let (val, heat) = ripple_rings(s.x, s.y, 0.66 * w, 0.66 * LH);
    let (sig, ink) = split_heat(s, val, heat, 0.85);
    Layers {
        sig,
        ink,
        ..Default::default()
    }
}

/// Ripple, with a drop splashing up: a tapering jet, a square drop and a
/// crown of square droplets.
fn splash(s: &Sample, w: f32) -> Layers {
    let (x, y) = (s.x, s.y);
    let (sx, sy) = (0.66 * w, 0.66 * LH);
    let mut l = ripple(s, w);
    let rise = sy - y; // height above the water at the source
    let (jet_h, base_hw, tip_hw) = (190.0, 24.0, 7.5);
    let hn = (rise / jet_h).clamp(0.0, 1.0);
    let half = tip_hw + (base_hw - tip_hw) * (1.0 - hn).powf(1.6); // flared at the water
    let in_column = rise > -8.0 && rise < jet_h;
    let jet = if in_column && (x - sx).abs() < half {
        1.0 - 0.42 * hn
    } else {
        0.0
    };
    // The drop pinching off the top: square, of course.
    let (drop_c, drop_hw) = (sy - jet_h - 62.0, 15.0);
    let drop_d = (x - sx).abs().max((y - drop_c).abs());
    let drop = if drop_d < drop_hw { 0.95 } else { 0.0 };
    // A crown of droplets thrown out along parabolic arcs, shrinking as they fly.
    let mut crown = 0.0_f32;
    for (side, reach, peak) in [(-1.0, 250.0, 175.0), (1.0, 270.0, 150.0)] {
        for (u, r, v) in [
            (0.2, 9.5, 0.95),
            (0.4, 8.5, 0.9),
            (0.6, 7.5, 0.85),
            (0.78, 6.5, 0.75),
            (0.93, 5.5, 0.6),
        ] {
            let cx = sx + side * reach * u;
            let cy = sy - peak * 4.0 * u * (1.0 - u) - 10.0;
            if (x - cx).abs().max((y - cy).abs()) < r {
                crown = crown.max(v);
            }
        }
    }
    // A soft halftone glow round the jet and drop, so the splash reads as lit.
    let gap = if in_column {
        (x - sx).abs() - half
    } else {
        1e3
    }
    .min(drop_d - drop_hw);
    let glow = if rise > -8.0 {
        0.5 * (-gap.max(0.0) / 22.0).exp()
    } else {
        0.0
    };
    if glow > 0.06 {
        // Rings behind the splash are hidden by it.
        l.sig = glow;
        l.ink = 0.0;
        l.occlude = 1.0;
    }
    l.sig_flat = jet.max(drop).max(crown);
    l
}

/// A bundle of fine fibres, pinched together at a hot point and splayed at
/// the ends.
fn threads(s: &Sample, w: f32, fibers: &[Fiber]) -> Layers {
    let (x, y) = (s.x, s.y);
    let t = x / w;
    let t0 = 0.62; // the pinch
    let (spread_l, spread_r) = (170.0, 120.0);
    let line_hw = 3.2;
    let spine_at =
        |tt: f32| LH * (0.61 + 0.19 * (PI * tt).cos() + 0.025 * (2.4 * PI * tt + 0.4).sin());
    let spread_at = |tt: f32| {
        let (sd, spread) = if tt < t0 {
            ((t0 - tt) / t0, spread_l)
        } else {
            ((tt - t0) / (1.0 - t0), spread_r)
        };
        5.0 + spread * sd.max(0.0).powf(1.6)
    };
    let side = if t < t0 {
        (t0 - t) / t0
    } else {
        (t - t0) / (1.0 - t0)
    };
    let heat = (-sq(side / 0.62)).exp();
    let (mut core, mut glow) = (0.0_f32, 0.0_f32);
    for f in fibers {
        let yi =
            |tt: f32| spine_at(tt) + spread_at(tt) * (f.c + 0.32 * (TAU * f.fr * tt + f.ph).sin());
        let y0 = yi(t);
        let slope = yi(t + 1.0 / w) - y0; // per logical px of x
        let d = (y - y0).abs() / (1.0 + slope * slope).sqrt();
        if d < line_hw {
            core = core.max(f.b);
        }
        glow += f.b * (-d / 16.0).exp();
    }
    let sp = spine_at(t);
    let (bx, by) = ((t - t0) * w / 300.0, (y - sp) / 85.0);
    let bloom = (-(bx * bx + by * by)).exp(); // elongated along the spine, centred on the pinch
    let hot = 0.22 * glow * heat.powf(1.5) + 0.75 * bloom;
    let val = core * (0.55 + 0.6 * heat).max(0.0);
    let val = val.max(hot.min(0.95)) * smoothstep(0.0, 0.08, t) * smoothstep(1.0, 0.94, t);
    let warm = heat.powf(0.8) > bayer2(s.gx, s.gy) * 0.9;
    let clear = smoothstep(60.0, 260.0, (y - sp).abs());
    Layers {
        sig: if warm { val } else { 0.0 },
        ink: if warm { 0.0 } else { val * 0.9 },
        sig_flat: if warm { core } else { 0.0 },
        ink_flat: 0.0,
        occlude: 1.0 - clear,
    }
}

/// A wide ribbon twisting through space, shaded in halftone: accent face,
/// ink back.
fn ribbon(s: &Sample, w: f32) -> Layers {
    let (width, turns, twist0, curl, light, rim_px) = (0.13, 1.15, 0.9, 0.9, 0.5, 3.5);
    let (x, y) = (s.x, s.y);
    let t = x / w;
    let f = |tt: f32| LH * (0.60 + 0.20 * (PI * tt).cos() + 0.03 * (2.3 * PI * tt + 0.3).sin());
    let fy = f(t);
    let slope = f(t + 1.0 / w) - fy;
    let off = (y - fy) / (1.0 + slope * slope).sqrt();
    let rw = LH * width * (0.25 + 0.75 * (PI * t.clamp(0.0, 1.0)).sin().powf(0.9));
    let th = TAU * (turns * t + 0.3 * t * t) + twist0;
    let ct = th.cos();
    let half = rw * ct.abs().max(0.035);
    let sv = off / half;
    let inside = sv.abs() <= 1.0;
    let front = ct > 0.0;
    let ang = th + curl * sv * ct.signum(); // a slightly curled cross-section
    let diffuse = (ang - light).cos().clamp(0.0, 1.0);
    let spec = (-sq(((ang - light + PI).rem_euclid(TAU) - PI) / 0.22)).exp();
    let shade = 0.08 + 0.55 * diffuse.powf(1.5) + 0.8 * spec;
    let rim = inside && sv.abs() > 1.0 - rim_px / half.max(1e-3);
    let endfade = smoothstep(0.0, 0.12, t) * smoothstep(1.0, 0.86, t);
    let val = if inside { shade * endfade } else { 0.0 };
    Layers {
        sig: if inside && front { val } else { 0.0 },
        ink: if inside && !front { val * 0.8 } else { 0.0 },
        sig_flat: if rim && front { endfade } else { 0.0 },
        ink_flat: if rim && !front { endfade * 0.6 } else { 0.0 },
        occlude: if inside {
            1.0
        } else {
            1.0 - smoothstep(30.0, 200.0, off.abs() - rw)
        },
    }
}

/// Ridgelines against a low sky glow; their silhouettes cut crisp edges in
/// the halftone, the far ones in the accent and the near ones in ink.
fn ridges(s: &Sample, w: f32, layers: &[[f32; 3]]) -> Layers {
    let (x, y) = (s.x, s.y);
    let (sunx, suny) = (0.66 * w, LH * 0.62);
    let below_sun = if y < suny { 1.0 } else { 0.0 };
    let sky = (-sq((x - sunx) / 620.0) - sq((y - suny) / 300.0) * below_sun).exp() * 1.05;
    let mut val = sky;
    let mut warm = true;
    let mut ground = false;
    let k_max = (layers.len().max(2) - 1) as f32;
    for (k, &[a, b, c]) in layers.iter().enumerate() {
        let depth = k as f32 / k_max; // 0 far .. 1 near
        let base = LH * (0.56 + 0.40 * depth.powf(1.25));
        let amp = 30.0 + 120.0 * depth;
        let fq = 1.0 - 0.45 * depth;
        let n = 0.55 * (x * 0.0042 * fq + a).sin()
            + 0.3 * (x * 0.0113 * fq + b).sin()
            + 0.15 * (1.0 - 2.0 * (x * 0.026 * fq + c).sin().abs());
        let crest = base - amp * (0.5 + 0.5 * n);
        if y >= crest {
            let dd = y - crest;
            let rim = (1.15 - 0.35 * depth) * (-dd / (10.0 + 26.0 * depth)).exp();
            let body = 0.06 * (1.0 - depth) + 0.25 * sky * (-dd / 60.0).exp() * (1.0 - depth);
            val = rim.max(body);
            warm = (1.0 - 0.75 * depth) > bayer2(s.gx, s.gy);
            ground = true;
        }
    }
    Layers {
        sig: if warm { val } else { 0.0 },
        ink: if warm { 0.0 } else { val * 0.9 },
        occlude: if ground {
            1.0
        } else {
            1.0 - smoothstep(0.5, 0.15, sky)
        },
        ..Default::default()
    }
}

/// Planets on tilted orbits round a square star. Orbits pass behind the
/// star, the inner ones hot, the outer ones cooling to ink; one orbit is a
/// belt of debris.
fn orbits(s: &Sample, w: f32, orbits: &[Orbit]) -> Layers {
    let (cx, cy) = (0.6 * w, 0.57 * LH);
    let (tilt, squash): (f32, f32) = (-0.16, 0.3);
    let (dx, dy) = (s.x - cx, s.y - cy);
    let (tc, ts) = (tilt.cos(), tilt.sin());
    // Into the orbital plane: p along the major axis, q towards the viewer.
    let p = dx * tc + dy * ts;
    let q = -dx * ts + dy * tc;
    let qs = q / squash;
    let rho = p.hypot(qs).max(1e-3);
    let side = 64.0;
    let star_d = dx.abs().max(dy.abs()) - side / 2.0;
    let behind_star = q < 0.0 && star_d < 10.0;

    // The halo stays below the star's level and falls away fast, so the
    // square keeps a crisp edge.
    let halo = 0.45 * (-star_d.max(0.0) / 34.0).exp() + 0.24 * (-rho / 210.0).exp();
    let mut out = Layers {
        sig: if star_d <= 0.0 { 1.1 } else { halo },
        sig_flat: if star_d <= 0.0 { 1.0 } else { 0.0 },
        occlude: 1.0 - smoothstep(0.3, 0.1, halo),
        ..Default::default()
    };
    if star_d <= 0.0 {
        return out;
    }
    let heat = smoothstep(520.0, 260.0, rho);
    let warm = heat > bayer2(s.gx, s.gy) * 0.98;
    let mut stroke = 0.0_f32;
    for o in orbits {
        // Distance from the ellipse, by its implicit function's gradient.
        let g = (p / rho).hypot(qs / (rho * squash)).max(1e-3);
        let d = (rho - o.r).abs() / g;
        if behind_star {
            continue;
        }
        let near = if q > 0.0 { 1.0 } else { 0.62 };
        if o.belt {
            // A belt: a scatter of debris along the orbit.
            if d < 18.0 {
                let h = hash32(s.gx.wrapping_mul(0x9e37_79b9) ^ s.gy.wrapping_mul(0x85eb_ca6b));
                if h.is_multiple_of(4) {
                    stroke = stroke.max(0.45 * near * smoothstep(18.0, 4.0, d) + 0.3);
                }
            }
            continue;
        }
        if d < 2.4 {
            stroke = stroke.max(0.7 * near);
        }
        // The planet, a square on its orbit, with a little glow.
        let pp = o.r * o.angle.cos();
        let pq = o.r * o.angle.sin() * squash;
        let (px, py) = (cx + pp * tc - pq * ts, cy + pp * ts + pq * tc);
        let pd = (s.x - px).abs().max((s.y - py).abs()) - o.planet / 2.0;
        let hidden = pq < 0.0 && (px - cx).abs().max((py - cy).abs()) < side / 2.0 + o.planet;
        if !hidden && o.planet > 0.0 {
            if pd <= 0.0 {
                stroke = stroke.max(if pq > 0.0 { 1.0 } else { 0.85 });
            } else if pd < 4.0 {
                // A dark gap round the planet, cut out of the orbit line.
                stroke = 0.0;
            } else {
                let glow = 0.42 * (-(pd - 4.0) / 8.0).exp();
                if warm {
                    out.sig = out.sig.max(glow);
                } else {
                    out.ink = out.ink.max(glow * 0.9);
                }
            }
        }
    }
    if warm {
        out.sig_flat = out.sig_flat.max(stroke);
    } else {
        out.ink_flat = out.ink_flat.max(stroke);
    }
    out
}

/// A burst of rays and flying debris from a hot square core, wrapped in a
/// halftone bloom.
fn nova(s: &Sample, w: f32, rays: &[Ray], debris: &[[f32; 3]]) -> Layers {
    let (cx, cy) = (0.6 * w, 0.52 * LH);
    let (dx, dy) = (s.x - cx, s.y - cy);
    let r = dx.hypot(dy);
    let a = dy.atan2(dx);
    let core_d = dx.abs().max(dy.abs()) - 21.0;
    let bloom = 0.95 * (-core_d.max(0.0) / 60.0).exp() + 0.32 * (-r / 280.0).exp();
    let heat = smoothstep(520.0, 70.0, r);
    let mut stroke = 0.0_f32;
    let mut haze = 0.0_f32;
    // Only the rays near this dot's angle can reach it.
    let n = rays.len();
    if n > 0 && core_d > 0.0 {
        let at = ((a + PI) / TAU * n as f32).floor() as isize;
        for i in at - 2..=at + 2 {
            let ray = rays[i.rem_euclid(n as isize) as usize];
            let mut da = (a - ray.angle).rem_euclid(TAU);
            if da > PI {
                da -= TAU;
            }
            let along = r * da.cos();
            let across = (r * da.sin()).abs();
            if along <= 0.0 {
                continue;
            }
            let fade = smoothstep(ray.len, ray.len * 0.12, along);
            // Thinner towards the tip.
            let half = 2.6 * (1.0 - 0.45 * along / ray.len).max(0.3) + 0.6;
            if across < half {
                stroke = stroke.max(ray.bright * fade);
            }
            haze = haze.max(0.4 * ray.bright * fade * (-across / 9.0).exp());
        }
    }
    for &[da, dr, size] in debris {
        let (px, py) = (cx + dr * da.cos(), cy + dr * da.sin());
        if (s.x - px).abs().max((s.y - py).abs()) < size / 2.0 {
            stroke = stroke.max(0.8);
        }
    }
    let (sig, ink) = split_heat(s, bloom.max(haze), heat, 0.85);
    let warm = sig > 0.0 || heat > bayer2(s.gx, s.gy) * 0.98;
    Layers {
        sig,
        ink,
        sig_flat: if core_d <= 0.0 {
            1.0
        } else if warm {
            stroke
        } else {
            0.0
        },
        ink_flat: if warm || core_d <= 0.0 { 0.0 } else { stroke },
        occlude: 1.0 - smoothstep(0.3, 0.08, bloom.max(haze)),
    }
}

/// A signal trace and its fading afterglow over an instrument's graticule.
fn waveform(s: &Sample, w: f32, phases: &[f32; 4]) -> Layers {
    let (x, y) = (s.x, s.y);
    let yc = 0.56 * LH;
    let t = x / w;
    let packet = |t: f32| (-sq((t - 0.58) / 0.24)).exp();
    let env = packet(t);
    let trace = |x: f32, k: f32| {
        let amp = (18.0 + 165.0 * packet(x / w)) * (1.0 - 0.1 * k);
        let shift = k * 0.32;
        let v = 0.74 * (x * 0.021 + phases[0] + shift).sin()
            + 0.26 * (x * 0.057 + phases[1] + shift * 1.7).sin()
            + 0.14 * (x * 0.0071 + phases[2]).sin();
        yc + amp * v
    };
    let mut out = Layers::default();
    // The trace and three echoes of it, cooling as they fade.
    for k in 0..4 {
        let kf = k as f32;
        let y0 = trace(x, kf);
        let slope = trace(x + 1.0, kf) - y0;
        let d = (y - y0).abs() / (1.0 + slope * slope).sqrt();
        if k == 0 {
            if d < 2.2 {
                out.sig_flat = 1.0;
            }
            out.sig = out
                .sig
                .max((0.75 * (-d / 12.0).exp() + 0.3 * (-d / 40.0).exp()) * (0.35 + 0.65 * env));
        } else if d < 1.8 {
            out.ink_flat = out.ink_flat.max(0.95 - 0.2 * kf);
        }
    }
    // The graticule: dashed divisions every 108px, centred on the trace,
    // with ticks along the two centre lines.
    let div = 108.0;
    let gx = x - w / 2.0;
    let gy = y - yc;
    let on_line = |v: f32, half: f32| (v - (v / div).round() * div).abs() < half;
    let dash = |v: f32| v.rem_euclid(12.0) < 6.0;
    let mut grid = 0.0_f32;
    if (on_line(gx, 1.6) && dash(y)) || (on_line(gy, 1.6) && dash(x)) {
        grid = 0.5;
    }
    let tick = |v: f32| (v - (v / (div / 5.0)).round() * (div / 5.0)).abs() < 1.6;
    if (gy.abs() < 7.0 && tick(gx)) || (gx.abs() < 7.0 && tick(gy)) {
        grid = 0.66;
    }
    out.ink_flat = out.ink_flat.max(grid);
    out.occlude = 1.0 - smoothstep(0.3, 0.1, out.sig);
    out
}

/// A spiral galaxy seen at an angle: a hot core, two arms broken into
/// clumps, and stars sparkling along them.
fn galaxy(s: &Sample, w: f32, phases: &[f32; 4], seed: u32) -> Layers {
    let (cx, cy) = (0.6 * w, 0.52 * LH);
    let (tilt, squash): (f32, f32) = (-0.4, 0.46);
    let (dx, dy) = (s.x - cx, s.y - cy);
    let (tc, ts) = (tilt.cos(), tilt.sin());
    let p = dx * tc + dy * ts;
    let q = (-dx * ts + dy * tc) / squash;
    let r = p.hypot(q);
    let theta = q.atan2(p);
    // Two logarithmic spiral arms.
    let wind = (r.max(10.0) / 70.0).ln() / 0.42;
    let psi = theta - wind + phases[0];
    let arm = (0.5 + 0.5 * (2.0 * psi).cos()).powf(3.0);
    let clumps = 0.45 + 0.85 * fbm(p / 60.0 + phases[1], q / 60.0 + phases[2], seed);
    let disc = (-r / 420.0).exp() * smoothstep(980.0, 560.0, r);
    let core = 1.2 * (-sq(r / 48.0)).exp() + 0.42 * (-r / 95.0).exp();
    let arms = 1.55 * arm * clumps * disc * smoothstep(30.0, 150.0, r);
    let val = core + arms + 0.1 * disc;
    let heat = smoothstep(380.0, 70.0, r) + 0.7 * smoothstep(0.6, 0.95, arm * clumps) * disc;
    let (sig, ink) = split_heat(s, val, heat, 0.9);
    // Bright young stars along the arms.
    let h = hash32(s.gx.wrapping_mul(0x9e37_79b9) ^ s.gy.wrapping_mul(0x85eb_ca6b) ^ seed);
    let sparkle = if h & 31 == 0 && arms > 0.22 { 0.9 } else { 0.0 };
    Layers {
        sig,
        ink,
        sig_flat: if sig > 0.0 { sparkle } else { 0.0 },
        ink_flat: if sig > 0.0 { 0.0 } else { sparkle },
        occlude: 1.0 - smoothstep(0.3, 0.06, val),
    }
}

type V3 = [f32; 3];

fn dot3(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(v: V3) -> V3 {
    let l = dot3(v, v).sqrt().max(1e-6);
    v.map(|c| c / l)
}

/// A globe seen from far away: its disc on the sheet, its axes in view
/// space (x right, y down, z towards the viewer) and where its light comes
/// from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Globe {
    cx: f32,
    cy: f32,
    r: f32,
    east: V3,
    north: V3,
    front: V3,
    /// Towards the sun.
    light: V3,
}

impl Globe {
    /// `roll` turns the pole clockwise in the picture, `lean` tips it
    /// towards the viewer, both in radians.
    fn new(cx: f32, cy: f32, r: f32, roll: f32, lean: f32, light: V3) -> Self {
        let (sl, cl) = lean.sin_cos();
        let (sr, cr) = roll.sin_cos();
        let turn = |v: V3| [v[0] * cr - v[1] * sr, v[0] * sr + v[1] * cr, v[2]];
        Self {
            cx,
            cy,
            r,
            east: turn([1.0, 0.0, 0.0]),
            north: turn([0.0, -cl, sl]),
            front: turn([0.0, sl, cl]),
            light: norm3(light),
        }
    }

    /// The dot in units of the radius from the centre, and its squared
    /// distance.
    fn disc(&self, s: &Sample) -> (f32, f32, f32) {
        let (dx, dy) = ((s.x - self.cx) / self.r, (s.y - self.cy) / self.r);
        (dx, dy, dx * dx + dy * dy)
    }

    /// A view-space vector in the body's terms: east, north, front.
    fn body(&self, v: V3) -> V3 {
        [dot3(v, self.east), dot3(v, self.north), dot3(v, self.front)]
    }

    /// The front of the sphere under a dot on the disc.
    fn surface(dx: f32, dy: f32, rr: f32) -> V3 {
        [dx, dy, (1.0 - rr).max(0.0).sqrt()]
    }
}

/// Body coordinates turned `spin` radians about the pole.
fn spun(b: V3, spin: f32) -> V3 {
    let (s, c) = spin.sin_cos();
    [b[0] * c - b[2] * s, b[1], b[0] * s + b[2] * c]
}

/// Latitude and longitude of body coordinates, in radians.
fn lat_lon(b: V3) -> (f32, f32) {
    (b[1].clamp(-1.0, 1.0).asin(), b[0].atan2(b[2]))
}

/// Smooth value noise in space, in about `[0, 1]`, one lattice cell per
/// unit: textures a sphere without seams or pinched poles.
fn noise3(p: V3, seed: u32) -> f32 {
    let f = p.map(f32::floor);
    let t = [p[0] - f[0], p[1] - f[1], p[2] - f[2]].map(|v| v * v * (3.0 - 2.0 * v));
    let i = f.map(|v| v as i32 as u32);
    let corner = |dx: u32, dy: u32, dz: u32| {
        unit(hash32(
            i[0].wrapping_add(dx).wrapping_mul(0x9e37_79b9)
                ^ i[1].wrapping_add(dy).wrapping_mul(0x85eb_ca6b)
                ^ i[2].wrapping_add(dz).wrapping_mul(0xc2b2_ae35)
                ^ seed.wrapping_mul(0x27d4_eb2f),
        ))
    };
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let face = |dz: u32| {
        let top = lerp(corner(0, 0, dz), corner(1, 0, dz), t[0]);
        let bottom = lerp(corner(0, 1, dz), corner(1, 1, dz), t[0]);
        lerp(top, bottom, t[1])
    };
    lerp(face(0), face(1), t[2])
}

/// Four octaves of [`noise3`], in about `[0, 1]`.
fn fbm3(p: V3, seed: u32) -> f32 {
    let (mut sum, mut amp, mut p) = (0.0, 0.5, p);
    for octave in 0..4u32 {
        sum += amp * noise3(p, seed.wrapping_add(octave * 101));
        // Turn each octave so the lattice never lines up.
        p = [
            p[0] * 1.6 + p[1] * 1.2 + 17.0,
            -p[0] * 1.2 + p[1] * 1.6 + 31.0,
            p[2] * 2.0 + 7.0,
        ];
        amp *= 0.5;
    }
    sum / 0.9375
}

/// How much of the light Saturn's rings stop at `rho` planet radii from
/// its centre: the C ring, the bright B ring, the Cassini Division, the A
/// ring with the Encke Gap, and the thin F ring.
fn ring_opacity(rho: f32) -> f32 {
    let band = |lo: f32, hi: f32| {
        smoothstep(lo - 0.006, lo + 0.006, rho) * smoothstep(hi + 0.006, hi - 0.006, rho)
    };
    let c = 0.28 * band(1.24, 1.53);
    let b = (0.7 + 0.28 * smoothstep(1.53, 1.75, rho)) * band(1.53, 1.95);
    let cassini = 0.07 * band(1.95, 2.03);
    let a = 0.62 * band(2.03, 2.27) * (1.0 - 0.85 * band(2.208, 2.226));
    let f = 0.55 * (-sq((rho - 2.33) / 0.006)).exp();
    // Ringlets: fine radial structure.
    let fine = 0.8 + 0.4 * value_noise(rho * 90.0, 0.5, 17);
    (c + b + cassini + a) * fine + f
}

/// Saturn: a banded globe in the accent and its rings in ink, the rings'
/// shadow across the globe and the globe's across the rings.
fn saturn(s: &Sample, g: &Globe) -> Layers {
    let (dx, dy, rr) = g.disc(s);
    let n = g.north;
    let l = g.light;
    // Where the dot's line of sight crosses the ring plane.
    let q = [dx, dy, -(dx * n[0] + dy * n[1]) / n[2].max(1e-3)];
    let rho = dot3(q, q).sqrt();
    let op = if (1.1..2.45).contains(&rho) {
        ring_opacity(rho)
    } else {
        0.0
    };
    let globe_shadow = {
        let t = -dot3(q, l);
        let c = [q[0] + t * l[0], q[1] + t * l[1], q[2] + t * l[2]];
        t > 0.0 && dot3(c, c) < 1.0
    };
    // The rings catch the sun at a low angle: brighter where they open to it.
    let ring = if globe_shadow {
        0.0
    } else {
        op * (0.75 + 0.35 * dot3(n, l).abs())
    };

    let planet = (rr < 1.0).then(|| {
        let p = Globe::surface(dx, dy, rr);
        let (lat, _) = lat_lon(g.body(p));
        let lambert = dot3(p, l).max(0.0);
        // The rings' shadow on the globe.
        let t = -dot3(p, n) / dot3(l, n);
        let ring_shadow = if t > 0.0 {
            let c = [p[0] + t * l[0], p[1] + t * l[1], p[2] + t * l[2]];
            0.92 * ring_opacity(dot3(c, c).sqrt()).min(1.0)
        } else {
            0.0
        };
        let bands = 0.74 + 0.26 * (lat * 11.0 + 0.8 * (lat * 27.0).sin()).sin()
            - 0.3 * smoothstep(0.85, 1.25, lat.abs());
        let lit = lambert.powf(0.8) * (0.6 + 0.4 * p[2]) * bands * (1.0 - ring_shadow);
        // Ringshine: light the rings throw back shows the night side faintly,
        // so the whole globe reads against the rings behind it.
        let ringshine = 0.2 * smoothstep(0.05, -0.15, dot3(p, l));
        (p[2], lit.max(ringshine))
    });

    let ring_in_front = op > 0.02 && planet.is_none_or(|(z, _)| q[2] > z);
    let show_ring = ring_in_front && (planet.is_none() || op > bayer2(s.gx, s.gy) * 0.9);
    let mut out = Layers {
        occlude: if planet.is_some() || op > 0.05 {
            1.0
        } else {
            0.0
        },
        ..Default::default()
    };
    if show_ring {
        out.ink = ring * 0.95;
    } else if let Some((_, v)) = planet {
        out.sig = v * 1.05;
    }
    out
}

/// Jupiter: belts in the accent and zones in ink, sheared by turbulence,
/// the Great Red Spot, and a moon with its shadow on the clouds.
fn jupiter(s: &Sample, g: &Globe, phases: &[f32; 4], seed: u32) -> Layers {
    let (dx, dy, rr) = g.disc(s);
    // A moon off the limb, lit by the same sun, and its shadow on the disc.
    let (mx, my, mr) = (1.32, -0.42, 0.055);
    let (mdx, mdy) = ((dx - mx) / mr, (dy - my) / mr);
    let mrr = mdx * mdx + mdy * mdy;
    if mrr < 1.0 {
        let p = Globe::surface(mdx, mdy, mrr);
        return Layers {
            ink: dot3(p, g.light).max(0.0) * 1.1,
            occlude: 1.0,
            ..Default::default()
        };
    }
    if rr >= 1.0 {
        return Layers::default();
    }
    let p = Globe::surface(dx, dy, rr);
    let shadow_at = (0.18 + 0.2 * phases[3].sin(), 0.12);
    if sq(dx - shadow_at.0) + sq(dy - shadow_at.1) < sq(mr * 0.9) {
        return Layers {
            occlude: 1.0,
            ..Default::default()
        };
    }
    let b = spun(g.body(p), phases[0]);
    let (lat, lon) = lat_lon(b);
    let deg = lat.to_degrees();
    // Shear along the bands, strongest at their edges.
    let turb = fbm3(b.map(|c| c * 3.0), seed) - 0.5;
    let wave = (lon * 14.0 + deg * 0.45 + phases[1]).sin() * (lon * 5.0 + phases[2]).cos();
    let w = deg + 9.0 * turb + 2.2 * wave;
    let belt =
        |c: f32, half: f32, dark: f32| dark * smoothstep(half + 1.5, half - 1.5, (w - c).abs());
    let mut dark = belt(14.0, 6.0, 1.0)
        .max(belt(-12.5, 5.0, 0.95))
        .max(belt(28.0, 3.0, 0.6))
        .max(belt(-31.0, 2.5, 0.55))
        .max(belt(39.0, 2.5, 0.4))
        .max(belt(-41.0, 2.5, 0.4))
        .max(0.55 * smoothstep(46.0, 62.0, w.abs()));
    // The Great Red Spot, south of its belt, on the face we see (centred
    // on longitude -spin). It is the belts' colour, so a pale collar and the
    // hollow it makes in the belt are what set it apart.
    let spot_lon = -phases[0] + 0.35 + 0.3 * phases[3].cos();
    let gl = (lon - spot_lon).sin().atan2((lon - spot_lon).cos());
    let (ex, ey) = (gl.to_degrees() * lat.cos() / 11.0, (deg + 23.5) / 5.5);
    let e = ex * ex + ey * ey;
    let spot = smoothstep(1.0, 0.8, e);
    let collar = smoothstep(0.85, 1.0, e) * smoothstep(1.7, 1.3, e);
    let hollow = smoothstep(3.2, 1.4, e);
    let streaks = fbm3(
        [b[0] * 10.0, b[1] * 40.0, b[2] * 10.0],
        seed.wrapping_add(4),
    );
    dark = dark * (0.55 + 0.9 * streaks) * (1.0 - hollow) + spot;
    let lambert = dot3(p, g.light).max(0.0);
    let shade = lambert.powf(0.7) * (0.45 + 0.55 * p[2].powf(0.6));
    let fine = 0.85 + 0.3 * fbm3(b.map(|c| c * 14.0), seed.wrapping_add(9));
    let belt_dot = collar < 0.5 && dark > bayer2(s.gx, s.gy) * 0.95;
    Layers {
        sig: if belt_dot {
            shade * (0.65 + 0.45 * dark.min(1.0) + 0.3 * spot) * fine
        } else {
            0.0
        },
        ink: if belt_dot {
            0.0
        } else {
            shade * (0.95 + 0.3 * collar) * fine
        },
        occlude: 1.0,
        ..Default::default()
    }
}

/// Where `lon` lies from `centre`, both in radians, wrapped to ±π.
fn lon_from(lon: f32, centre: f32) -> f32 {
    (lon - centre + PI).rem_euclid(TAU) - PI
}

/// Mars, drawn for a palette whose ink is a dark shade of its accent: the
/// rust surface in the accent, lightest towards the sun, and the dark
/// plains, the canyons of Valles Marineris and the Tharsis volcanoes in
/// ink. A thin haze lies on the lit limb. The seed turns the globe and
/// where the canyons sit on it.
fn mars(s: &Sample, g: &Globe, phases: &[f32; 4], seed: u32) -> Layers {
    let (dx, dy, rr) = g.disc(s);
    if rr >= 1.0 {
        let d = rr.sqrt();
        let lit = dot3([dx / d, dy / d, 0.0], g.light);
        let haze = 0.5 * (-(d - 1.0) * g.r / 6.0).exp() * smoothstep(-0.1, 0.5, lit);
        return Layers {
            sig: haze,
            occlude: smoothstep(0.08, 0.3, haze),
            ..Default::default()
        };
    }
    let p = Globe::surface(dx, dy, rr);
    let b = spun(g.body(p), phases[0]);
    let (lat, lon) = lat_lon(b);
    let lambert = dot3(p, g.light).max(0.0);
    let plains = smoothstep(0.48, 0.6, fbm3(b.map(|c| c * 1.6 + 3.0), seed));
    let detail = fbm3(b.map(|c| c * 7.0), seed.wrapping_add(11));
    // The canyons, kept on the face we see (centred on longitude -spin).
    let v = lon_from(lon, -phases[0] + 0.45 * (phases[1] / PI - 1.0));
    let canyon = |centre: f32, reach: f32, width: f32| {
        if v.abs() > reach {
            return 0.0;
        }
        let path = centre + 0.025 * (v * 9.0 + phases[2]).sin() + 0.04 * v;
        let half = width * (1.0 - sq(v / reach)).max(0.0).sqrt() + 0.004;
        smoothstep(half, half * 0.4, (lat - path).abs())
    };
    let canyons = canyon(-0.14, 0.55, 0.026).max(canyon(-0.2, 0.3, 0.012));
    // The Tharsis volcanoes west of them in a line, and Olympus Mons
    // beyond: each a dark ring round a caldera.
    let volcano = |lon_c: f32, lat_c: f32, r: f32| {
        let d = (v - lon_c).hypot((lat - lat_c) / lat.cos().max(0.2)) * lat.cos().max(0.2);
        let d = (v - lon_c).hypot(lat - lat_c).min(d);
        smoothstep(r * 0.35, 0.0, (d - r).abs()).max(smoothstep(r * 0.4, r * 0.2, d))
    };
    let volcanoes = volcano(-0.78, 0.16, 0.035)
        .max(volcano(-0.72, 0.02, 0.035))
        .max(volcano(-0.66, -0.13, 0.035))
        .max(volcano(-1.15, 0.32, 0.06));
    let dark = (plains * (0.55 + 0.6 * detail))
        .max(canyons)
        .max(volcanoes * 0.9);
    // Strong limb darkening: the edge of the disc falls to the dark tone.
    let shade = lambert.powf(0.85) * (0.5 + 0.5 * p[2]);
    if dark > bayer2(s.gx, s.gy) * 0.95 {
        Layers {
            ink: shade * (0.8 + 0.4 * detail) * 0.95,
            occlude: 1.0,
            ..Default::default()
        }
    } else {
        Layers {
            sig: shade * (0.8 + 0.4 * detail) * 1.6,
            occlude: 1.0,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Crater {
    /// The crater's centre on the unit sphere, in body coordinates.
    c: V3,
    /// Its radius, as an angle.
    a: f32,
}

/// The Moon in ink: dark seas, and craters whose walls catch the light near
/// the terminator. The seed picks the face and the craters.
fn moon(s: &Sample, g: &Globe, phases: &[f32; 4], craters: &[Crater], seed: u32) -> Layers {
    let (dx, dy, rr) = g.disc(s);
    if rr >= 1.0 {
        return Layers::default();
    }
    let p = Globe::surface(dx, dy, rr);
    let b = spun(g.body(p), phases[0]);
    let light = spun(g.body(g.light), phases[0]);
    // Tilt the normal by the slopes of every crater near the dot.
    let mut nrm = b;
    let mut floor = 0.0_f32;
    for c in craters {
        let cos_d = dot3(b, c.c);
        if cos_d < (1.8 * c.a).cos() {
            continue;
        }
        let u = cos_d.clamp(-1.0, 1.0).acos() / c.a;
        // Rising towards the rim inside, falling away outside.
        let slope = if u < 1.0 {
            0.9 * u
        } else {
            -0.7 * (-(u - 1.0) / 0.25).exp()
        };
        let away = norm3([
            cos_d * b[0] - c.c[0],
            cos_d * b[1] - c.c[1],
            cos_d * b[2] - c.c[2],
        ]);
        for (n, a) in nrm.iter_mut().zip(away) {
            *n -= slope * a;
        }
        if u < 0.85 {
            floor = floor.max(0.12);
        }
    }
    let nrm = norm3(nrm);
    // Crater walls catch the light a little past the terminator, no further:
    // beyond it they are in the shadow of the curve.
    let lambert = dot3(nrm, light).max(0.0) * smoothstep(-0.08, 0.12, dot3(b, light));
    let seas = smoothstep(0.53, 0.62, fbm3(b.map(|c| c * 1.4 + 7.0), seed));
    let grain = 0.8 + 0.4 * fbm3(b.map(|c| c * 12.0), seed.wrapping_add(5));
    let albedo = (1.0 - 0.4 * seas) * grain * (1.0 - floor);
    Layers {
        ink: lambert.powf(0.9) * albedo * 1.5,
        occlude: 1.0,
        ..Default::default()
    }
}

/// The pulsar map of the Pioneer plaques and the Voyager record covers:
/// fourteen pulsars as lines from the Sun, each with its period written in
/// binary, in units of the hydrogen line's period (0.704 ns), and a long
/// line to the centre of the galaxy.
///
/// Directions are the map's, measured from the galactic centre line (which
/// points right); negative ones point up. Distances are the map's, with the
/// galactic centre at 100. From Wm. Robert Johnston, "Reading the
/// Pioneer/Voyager Pulsar Map", after the diagram in Sagan et al., *Murmurs
/// of Earth* (1978).
const PULSARS: [(f32, f32, &str); 14] = [
    (17.0, 27.0, "1000110001111100100011011101010"), // B1727-47
    (49.0, 2.0, "10110010011000101011101101111"),    // B1451-68
    (58.0, 56.0, "100000110110010110001001111000"),  // B1240-64
    (95.0, 15.0, "111100011011011001010100111"),     // B0833-45, Vela
    (129.0, 1.0, "10101011011001101100101000011"),   // B0950+08
    (162.0, 2.0, "101100111011010101011110001011"),  // B0823+26
    (174.0, 18.0, "10110011100000101010000010"),     // B0531+21, the Crab
    (177.0, 11.0, "100111101000110101000100111000100"), // B0525+21
    (-145.0, 7.0, "111100011111100011111000010110"), // B0329+54
    (-97.0, 10.0, "101101100101101001000010110001"), // B2217+47
    (-68.0, 3.0, "101111001111001110011000001101"),  // B2016+28
    (-52.0, 40.0, "11110010111110001110100011110"),  // B1933+16
    (-45.0, 1.0, "10011001011010111010010111000"),   // B1929+10
    (-16.0, 4.0, "100000110100101010001110101100"),  // B1642-03
];

/// Draws [`PULSARS`]. Each line is long enough for its code and grows with
/// the square root of the pulsar's distance beyond that, so the nearest
/// still carry theirs (the map's own lengths run from 1 to 56). The code
/// runs out to the line's tip, one mark a digit: 1 a wide mark in the
/// accent, 0 a narrow one in ink, so it reads by shape in any palette; the
/// dot field is too coarse for the plaque's hairline bars and dashes. No
/// source we found says which end of a line its number starts at; this
/// puts the most significant digit nearest the Sun.
fn pulsars(s: &Sample, w: f32) -> Layers {
    let (cx, cy) = (0.42 * w, 0.5 * LH);
    let (dx, dy) = (s.x - cx, s.y - cy);
    let r = dx.hypot(dy);
    // Digit pitch, half a mark's length, where the lines start, how much
    // distance adds, and how far the galactic centre line runs.
    let (slot, mark, inner, grow, centre) = (11.5, 3.4, 70.0, 100.0, 860.0);
    // Half widths: the plain line, a 0, a 1, and the tick at a line's end.
    // Rows of dots are up to 7 logical px apart (across a cell gap), so a
    // straight stroke narrower than that can miss every dot.
    let (line, zero, one, tick) = (3.6, 3.8, 7.5, 10.0);
    let (faint, bright) = (0.5, 0.95);
    let mut out = Layers::default();
    // The Sun: a small square with a halftone glow.
    let sun_d = dx.abs().max(dy.abs()) - 8.0;
    let glow = 0.8 * (-sun_d.max(0.0) / 16.0).exp() + 0.22 * (-r / 140.0).exp();
    out.sig = glow;
    if sun_d <= 0.0 {
        out.sig_flat = 1.0;
    }
    // The line to the galactic centre: plain, with a tick at its end.
    if (dx > inner && dx < centre && dy.abs() < line)
        || ((dx - centre).abs() < line && dy.abs() < tick)
    {
        out.ink_flat = faint;
    }
    for &(angle, dist, bits) in &PULSARS {
        let (sa, ca) = angle.to_radians().sin_cos();
        let along = dx * ca + dy * sa;
        let across = (-dx * sa + dy * ca).abs();
        let n = bits.len() as f32;
        let len = inner + n * slot + grow * (dist / 56.0).sqrt();
        if along < inner || along > len + slot || across > tick {
            continue;
        }
        let code = len - n * slot;
        // The plain line in to the code, and the tick past its last digit.
        if (along < code && across < line) || ((along - len - 4.0).abs() < line && across < tick) {
            out.ink_flat = out.ink_flat.max(faint);
            continue;
        }
        let i = ((along - code) / slot).floor().max(0.0) as usize;
        let Some(&bit) = bits.as_bytes().get(i) else {
            continue;
        };
        let u = (along - code - (i as f32 + 0.5) * slot).abs();
        if u > mark {
            continue;
        }
        if bit == b'1' {
            if across < one {
                out.sig_flat = out.sig_flat.max(bright);
            }
        } else if across < zero {
            out.ink_flat = out.ink_flat.max(bright);
        }
    }
    out.occlude = if out.sig_flat > 0.0 || out.ink_flat > 0.0 {
        1.0
    } else {
        1.0 - smoothstep(0.3, 0.08, glow)
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for f in Foreground::ALL {
            assert_eq!(Foreground::from_id(f.id()), Some(f));
        }
    }

    #[test]
    fn every_effect_lights_something_and_stays_finite() {
        for effect in Foreground::ALL {
            let spec = ForegroundSpec {
                effect,
                ..Default::default()
            };
            let fg = PreparedForeground::new(&spec, 1920.0);
            let mut lit = 0;
            for gy in 0..230u32 {
                for gx in 0..350u32 {
                    let s = Sample {
                        x: gx as f32 * 5.5,
                        y: gy as f32 * 4.75,
                        row: (gy / 4) as i32,
                        gx,
                        gy,
                    };
                    let l = fg.sample(&s);
                    for v in [l.sig, l.ink, l.sig_flat, l.ink_flat, l.occlude] {
                        assert!(v.is_finite() && v >= 0.0, "{effect:?} gave {l:?}");
                    }
                    assert!(l.occlude <= 1.0);
                    lit += (l.sig.max(l.ink).max(l.sig_flat).max(l.ink_flat) > 0.35) as u32;
                }
            }
            if effect == Foreground::None {
                assert_eq!(lit, 0);
            } else {
                assert!(lit > 200, "{effect:?} lit only {lit} dots");
            }
        }
    }

    #[test]
    fn pulsar_codes_are_the_pulsars_periods() {
        // Periods in seconds, from the same table as the codes.
        let periods = [
            0.8296830003,
            0.2633767643,
            0.3880000002,
            0.0892187481,
            0.2530650432,
            0.5306595992,
            0.0331296448,
            3.7454907997,
            0.7145186427,
            0.5384673780,
            0.5579533903,
            0.3587354200,
            0.2265170382,
            0.3876887792,
        ];
        // The hydrogen line's period, the map's unit of time.
        let unit = 1.0 / 1_420_405_751.768_f64;
        for ((_, _, bits), period) in PULSARS.iter().zip(periods) {
            let v = u64::from_str_radix(bits, 2).unwrap() as f64 * unit;
            assert!(
                (v / period - 1.0).abs() < 1e-6,
                "{bits}: {v} s, not {period} s"
            );
        }
    }

    #[test]
    fn seeds_change_only_seeded_effects() {
        for effect in Foreground::ALL {
            let a = PreparedForeground::new(
                &ForegroundSpec {
                    effect,
                    seed: 1,
                    ..Default::default()
                },
                1920.0,
            );
            let b = PreparedForeground::new(
                &ForegroundSpec {
                    effect,
                    seed: 2,
                    ..Default::default()
                },
                1920.0,
            );
            let differs = (0..240u32 * 140).any(|i| {
                let (gx, gy) = (i % 240, i / 240);
                let s = Sample {
                    x: gx as f32 * 8.0,
                    y: gy as f32 * 7.7,
                    row: (gy / 4) as i32,
                    gx,
                    gy,
                };
                a.sample(&s) != b.sample(&s)
            });
            assert_eq!(differs, effect.seeded(), "{effect:?}");
        }
    }
}
