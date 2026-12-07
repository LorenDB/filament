//! Foregrounds drawn by tracing rather than by a formula per dot: a strange
//! attractor's orbit, counted into a density map, and bubble-chamber tracks,
//! stamped bubble by bubble. Both are drawn once, into a [`Raster`], when
//! the foreground is prepared.

use super::{Layers, Sample, split_heat};
use crate::field::{Raster, Rng, SHEET as LH, smoothstep};
use std::f32::consts::PI;

/// Attractor maps, as (Clifford, a, b, c, d): Clifford's
/// `x' = sin(a y) + c cos(a x), y' = sin(b x) + d cos(b y)`, or Peter de
/// Jong's `x' = sin(a y) - cos(b x), y' = sin(c x) - cos(d y)`. Each was
/// picked for a shape that reads in dots.
const ATTRACTORS: [(bool, [f32; 4]); 8] = [
    (true, [-1.4, 1.6, 1.0, 0.7]),
    (false, [1.641, 1.902, 0.316, 1.525]),
    (false, [2.01, -2.53, 1.61, -0.33]),
    (false, [-0.827, -1.637, 1.659, -0.943]),
    (true, [1.6, -0.6, -1.2, 1.6]),
    (false, [0.97, -1.899, 1.381, -1.506]),
    (false, [-2.0, -2.0, -1.2, 2.0]),
    (true, [1.3, 1.7, 0.5, 1.4]),
];

fn attractor_step(clifford: bool, [a, b, c, d]: [f32; 4], x: f32, y: f32) -> (f32, f32) {
    if clifford {
        (
            (a * y).sin() + c * (a * x).cos(),
            (b * x).sin() + d * (b * y).cos(),
        )
    } else {
        ((a * y).sin() - (b * x).cos(), (c * x).sin() - (d * y).cos())
    }
}

/// How many cells of a 64 x 64 grid over its bounds an orbit visits: a
/// map that has settled on a point or a short cycle visits few.
fn spread(clifford: bool, p: [f32; 4]) -> usize {
    let (mut x, mut y) = (0.1, 0.1);
    let mut pts = Vec::with_capacity(4000);
    for i in 0..4100 {
        (x, y) = attractor_step(clifford, p, x, y);
        if i >= 100 {
            pts.push((x, y));
        }
    }
    let mut seen = vec![false; 64 * 64];
    for &(x, y) in &pts {
        // Every map stays within [-3, 3].
        let cx = ((x + 3.0) / 6.0 * 64.0).clamp(0.0, 63.0) as usize;
        let cy = ((y + 3.0) / 6.0 * 64.0).clamp(0.0, 63.0) as usize;
        seen[cy * 64 + cx] = true;
    }
    seen.iter().filter(|&&s| s).count()
}

/// The attractor the seed picks, its orbit counted into cells and toned
/// on a log scale to about `[0, 1]`, fitted into 80% of the sheet's height
/// round `(0.6 w, 0.5 LH)`. Seeds past the list's end nudge its maps.
pub(super) fn trace_attractor(seed: u32, w: f32) -> Raster {
    let n = ATTRACTORS.len();
    let (clifford, base) = ATTRACTORS[seed as usize % n];
    let mut p = base;
    if seed as usize >= n {
        let mut rng = Rng::new(seed as u64 ^ 0xa77a_c702);
        let nudged = p.map(|v| v + rng.range(-0.06, 0.06));
        if spread(clifford, nudged) > spread(clifford, base) / 2 {
            p = nudged;
        }
    }
    let (mut x, mut y) = (0.1_f32, 0.1_f32);
    for _ in 0..100 {
        (x, y) = attractor_step(clifford, p, x, y);
    }
    let (mut lo, mut hi) = ([x, y], [x, y]);
    let (mut bx, mut by) = (x, y);
    for _ in 0..30_000 {
        (bx, by) = attractor_step(clifford, p, bx, by);
        lo = [lo[0].min(bx), lo[1].min(by)];
        hi = [hi[0].max(bx), hi[1].max(by)];
    }
    let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-3);
    let k = 0.8 * LH / span;
    let (cx, cy) = (0.6 * w, 0.5 * LH);
    let (mx, my) = ((lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0);
    let (half_w, half_h) = ((hi[0] - lo[0]) * k / 2.0, (hi[1] - lo[1]) * k / 2.0);
    let mut raster = Raster::new(
        cx - half_w - 8.0,
        cy - half_h - 8.0,
        cx + half_w + 8.0,
        cy + half_h + 8.0,
        2.5,
    );
    for _ in 0..900_000 {
        (x, y) = attractor_step(clifford, p, x, y);
        raster.add(cx + (x - mx) * k, cy + (y - my) * k, 1.0);
    }
    raster.blur();
    // Tone by the log of the count, against a high percentile rather than
    // the peak, which a few cells where the orbit lingers would set.
    let values = raster.values_mut();
    let mut lit: Vec<f32> = values.iter().copied().filter(|&v| v > 0.0).collect();
    if lit.is_empty() {
        return raster;
    }
    let at = ((lit.len() as f32 * 0.995) as usize).min(lit.len() - 1);
    let top = *lit.select_nth_unstable_by(at, f32::total_cmp).1;
    let scale = 1.0 / (1.0 + top).ln();
    for v in values.iter_mut() {
        *v = ((1.0 + *v).ln() * scale).min(1.15);
    }
    raster
}

/// A strange attractor's orbit: thin threads where it seldom goes, in ink,
/// thickening to the accent where it crowds.
pub(super) fn attractor(s: &Sample, density: &Raster) -> Layers {
    let d = density.get_smooth(s.x, s.y);
    let v = 1.35 * smoothstep(0.15, 0.85, d);
    let heat = smoothstep(0.6, 0.92, d);
    let (sig, ink) = split_heat(s, v, heat, 1.0);
    Layers {
        sig,
        ink,
        occlude: smoothstep(0.06, 0.3, v),
        ..Default::default()
    }
}

/// Raster values for the chamber: an accent bubble, an ink one, and the
/// fiducial marks.
const HOT: f32 = 1.0;
const COOL: f32 = 0.7;
const MARK: f32 = 0.45;

/// A bubble chamber being drawn: bubbles stamped along charged particles'
/// paths as they curl in the magnetic field.
struct Chamber {
    raster: Raster,
    rng: Rng,
}

/// Where a track ended, and points along it.
struct Traced {
    end: (f32, f32),
    dir: f32,
    points: Vec<(f32, f32, f32)>,
}

impl Chamber {
    /// Traces a particle from `(x, y)` heading `dir`, curving on a radius of
    /// `radius` pixels, clockwise for a positive `charge`. As it slows the
    /// radius shrinks by `shrink` for every pixel it goes, so a slow one
    /// spirals in. It stops after `len` pixels, off the chamber, or once
    /// its radius is under `r_min`. A bubble forms every 2 px with chance
    /// `density`, more often as the particle slows.
    #[allow(clippy::too_many_arguments)]
    fn trace(
        &mut self,
        (mut x, mut y): (f32, f32),
        mut dir: f32,
        charge: f32,
        mut radius: f32,
        shrink: f32,
        r_min: f32,
        len: f32,
        density: f32,
        value: f32,
    ) -> Traced {
        let ds = 2.0;
        let mut points = Vec::new();
        let mut steps = 0u32;
        while (steps as f32) * ds < len && self.raster.contains(x, y) && radius > r_min {
            let slow = smoothstep(80.0, 15.0, radius);
            if self.rng.chance(density + (1.0 - density) * 0.8 * slow) {
                let r = 3.5 + self.rng.range(0.0, 0.9) + 0.5 * slow;
                self.raster.stamp(x, y, r, value);
            }
            if steps.is_multiple_of(20) {
                points.push((x, y, dir));
            }
            dir += charge / radius * ds;
            radius -= shrink * ds;
            x += ds * dir.cos();
            y += ds * dir.sin();
            steps += 1;
        }
        Traced {
            end: (x, y),
            dir,
            points,
        }
    }

    /// An electron knocked out of an atom by a passing track: a short curl.
    fn delta_ray(&mut self, at: (f32, f32), dir: f32, value: f32) {
        let side = if self.rng.chance(0.5) { 1.0 } else { -1.0 };
        let r = self.rng.range(16.0, 40.0);
        let turn = side * self.rng.range(0.5, 1.3);
        let shrink = self.rng.range(0.12, 0.2);
        self.trace(at, dir + turn, -side, r, shrink, 9.0, 400.0, 0.85, value);
    }

    /// A neutral particle's decay into a pair of opposite charges: unseen
    /// until it decays, then a V opening into two curves.
    fn pair(&mut self, at: (f32, f32), dir: f32, radius: f32, shrink: f32, open: f32) {
        for side in [1.0, -1.0] {
            let r = radius * self.rng.range(0.7, 1.3);
            let spread = open * self.rng.range(0.4, 1.0);
            self.trace(
                at,
                dir + side * spread,
                side,
                r,
                shrink,
                20.0,
                6000.0,
                0.6,
                HOT,
            );
        }
    }
}

/// Draws a bubble chamber photograph: beam particles crossing from the
/// left, one of them striking a nucleus in a spray of secondaries, with
/// electron spirals, a neutral particle's V and delta rays, over the
/// chamber's fiducial crosses.
pub(super) fn trace_tracks(seed: u32, w: f32) -> Raster {
    let mut c = Chamber {
        raster: Raster::new(-0.3 * w, -0.3 * LH, 1.3 * w, 1.3 * LH, 3.0),
        rng: Rng::new(seed as u64 ^ 0x7ac4_5b0b_1e00),
    };
    // Fiducial crosses, in a grid fixed to the chamber's window.
    for i in 0..4 {
        for j in 0..3 {
            let (fx, fy) = ((0.14 + 0.24 * i as f32) * w, (0.2 + 0.3 * j as f32) * LH);
            for t in -6..=6 {
                let t = t as f32 * 2.0;
                c.raster.stamp(fx + t, fy, 3.7, MARK);
                c.raster.stamp(fx, fy + t, 3.7, MARK);
            }
        }
    }
    // The beam, nearly straight; one particle stops at the event.
    let beams = 7;
    let event = c.rng.below(3) + 2;
    let start_x = -0.3 * w + 4.0;
    let vertex_x = c.rng.range(0.36, 0.46) * w;
    let mut vertex = (vertex_x, 0.5 * LH);
    let mut beam_dir = 0.0;
    let mut along = Vec::new();
    for b in 0..beams {
        let y = (0.08 + 0.84 * (b as f32 + c.rng.range(0.2, 0.8)) / beams as f32) * LH;
        let dir = c.rng.range(-0.035, 0.0);
        let len = if b == event {
            vertex_x - start_x
        } else {
            1.6 * w + 40.0
        };
        let t = c.trace((start_x, y), dir, 1.0, 9000.0, 0.0, 10.0, len, 0.5, COOL);
        if b == event {
            vertex = t.end;
            beam_dir = t.dir;
        }
        along.extend(t.points);
    }
    // Delta rays off the beam, where it crosses the window.
    let inside: Vec<_> = along
        .into_iter()
        .filter(|&(x, y, _)| x > 0.05 * w && x < 0.95 * w && y > 0.05 * LH && y < 0.95 * LH)
        .collect();
    for _ in 0..9 {
        if inside.is_empty() {
            break;
        }
        let (x, y, dir) = inside[c.rng.below(inside.len())];
        c.delta_ray((x, y), dir, COOL);
    }
    // The event: a spray of secondaries, mostly forward.
    let n = 6 + c.rng.below(4);
    for _ in 0..n {
        let side = if c.rng.chance(0.5) { 1.0 } else { -1.0 };
        let dir = beam_dir + side * 1.1 * c.rng.f32().powf(1.6);
        let r = 260.0 + 2600.0 * c.rng.f32().powi(2);
        let charge = if c.rng.chance(0.55) { 1.0 } else { -1.0 };
        // Slow ones stop in the liquid, their tracks thickening.
        let (shrink, len) = if r < 520.0 {
            (c.rng.range(0.05, 0.15), c.rng.range(350.0, 1000.0))
        } else {
            (c.rng.range(0.0, 0.02), 6000.0)
        };
        let t = c.trace(vertex, dir, charge, r, shrink, 16.0, len, 0.62, HOT);
        if c.rng.chance(0.35) {
            let at = t.points[t.points.len() / 3];
            c.delta_ray((at.0, at.1), at.2, HOT);
        }
    }
    // A neutral particle flies off unseen and decays into a V.
    let dir = beam_dir + c.rng.range(-0.45, 0.45);
    let gap = c.rng.range(130.0, 280.0);
    let at = (vertex.0 + gap * dir.cos(), vertex.1 + gap * dir.sin());
    c.pair(at, dir, 700.0, 0.0, 0.32);
    // Gamma rays convert into electron pairs that spiral in as they slow.
    for _ in 0..2 {
        let dir = beam_dir + c.rng.range(-0.8, 0.8);
        let gap = c.rng.range(180.0, 480.0);
        let at = (vertex.0 + gap * dir.cos(), vertex.1 + gap * dir.sin());
        let r = c.rng.range(70.0, 200.0);
        let shrink = c.rng.range(0.07, 0.12);
        c.pair(at, dir, r, shrink, 0.08);
    }
    // A slow electron from somewhere else, spiralling in on its own.
    let at = (c.rng.range(0.55, 0.85) * w, c.rng.range(0.2, 0.8) * LH);
    let dir = c.rng.range(-PI, PI);
    let r = c.rng.range(90.0, 160.0);
    c.trace(at, dir, -1.0, r, 0.08, 20.0, 6000.0, 0.75, COOL);
    c.raster
}

/// Bubble-chamber tracks: what [`trace_tracks`] drew, as crisp dots.
pub(super) fn tracks(s: &Sample, chamber: &Raster) -> Layers {
    let v = chamber.get(s.x, s.y);
    if v <= 0.0 {
        return Layers::default();
    }
    if v >= HOT {
        Layers {
            sig_flat: 0.95,
            occlude: 1.0,
            ..Default::default()
        }
    } else {
        Layers {
            ink_flat: v,
            occlude: 1.0,
            ..Default::default()
        }
    }
}
