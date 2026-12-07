//! Foregrounds of things seen in the sky or from space: a planet's limb at
//! sunrise, a black hole and its disc, and a comet.

use super::{Layers, Ray, Sample, noise3, split_heat};
use crate::field::{SHEET as LH, bayer2, fbm, hash32, smoothstep, sq, unit};

/// A planet's edge seen from orbit at sunrise: the night side below with
/// its cities lit, and a thin shell of air glowing along the limb,
/// brightest where the Sun rises over it, flaring along the horizon.
pub(super) fn limb(s: &Sample, w: f32, seed: u32) -> Layers {
    let radius = 2.6 * LH;
    let (cx, cy) = (0.45 * w, 0.74 * LH + radius);
    let (dx, dy) = (s.x - cx, s.y - cy);
    let alt = dx.hypot(dy) - radius;
    // Distance along the limb from its highest point, rightwards.
    let arc = radius * dx.atan2(-dy);
    let sun_arc = 0.22 * w;
    let off = (arc - sun_arc).abs();
    let near = (-off / 380.0).exp();
    let dawn = (-off / 1300.0).exp();
    // The Sun sits on the limb, square to it: `u` runs along the horizon
    // there and `n` straight up from it.
    let (sp, cp) = (sun_arc / radius).sin_cos();
    let half = 26.0;
    let sun_alt = half + 2.0;
    let (sx, sy) = (cx + (radius + sun_alt) * sp, cy - (radius + sun_alt) * cp);
    let (ex, ey) = (s.x - sx, s.y - sy);
    let (u, n) = (ex * cp + ey * sp, ex * sp - ey * cp);
    let sun_d = u.abs().max(n.abs()) - half;
    // Glows stay under the Sun's own brightness, so the solid square shows.
    let halo = 0.42 * (-sun_d.max(0.0) / 20.0).exp() + 0.16 * (-ex.hypot(ey) / 180.0).exp();
    let streak = 0.4 * (-u.abs() / 600.0).exp() * (-n.abs() / 8.0).exp();

    let mut out = if alt >= 0.0 {
        // The air: a bright line at the limb, a glow over it, and a faint
        // band of airglow higher up.
        let glow = (0.5 * near + 0.14 * dawn + 0.04) * (-alt / (12.0 + 46.0 * near)).exp();
        let airglow = 0.42 * (-sq((alt - 30.0) / 4.5)).exp() * (1.0 - 0.7 * near);
        let soft = glow.max(halo).max(streak);
        let (sig, ink) = split_heat(s, soft, 1.6 * near + halo, 0.9);
        let mut l = Layers {
            sig,
            ink: ink.max(airglow),
            occlude: smoothstep(0.06, 0.3, soft.max(airglow)),
            ..Default::default()
        };
        if (alt - 1.5).abs() < 3.7 {
            let v = 0.45 + 0.55 * dawn;
            if smoothstep(0.04, 0.4, near) > bayer2(s.gx, s.gy) * 0.98 {
                l.sig_flat = v;
            } else {
                l.ink_flat = v;
            }
            l.occlude = 1.0;
        }
        l
    } else {
        // The planet, its surface foreshortened towards the limb: day
        // breaking on the clouds near the Sun, and night beyond.
        let depth = -alt;
        let (pu, pv) = (arc / 150.0, (depth / 40.0).sqrt() * 2.2);
        let lit = (-off / 300.0).exp() * (-depth / 50.0).exp();
        let cloud = smoothstep(0.42, 0.72, fbm(pu, pv, seed));
        let day = lit * (0.12 + 0.75 * cloud) + 0.5 * halo * (-depth / 30.0).exp();
        let (sig, ink) = split_heat(s, day, lit * cloud * 1.4, 1.0);
        let mut l = Layers {
            sig,
            ink,
            occlude: 1.0,
            ..Default::default()
        };
        // Cities on land in the dark, hidden by cloud and lost in the haze
        // near the limb.
        let land = smoothstep(
            0.56,
            0.68,
            fbm(pu * 1.3 + 11.0, pv * 1.2 + 5.0, seed ^ 0x517e),
        );
        let night = smoothstep(0.25, 0.02, lit);
        let chance = 0.3 * land * night * (1.0 - 0.75 * cloud) * smoothstep(8.0, 70.0, depth);
        let h = unit(hash32(
            s.gx.wrapping_mul(0x9e37_79b9)
                ^ s.gy.wrapping_mul(0x85eb_ca6b)
                ^ seed.wrapping_mul(0x27d4_eb2f),
        ));
        if h < chance * 0.45 {
            l.sig_flat = 0.95;
        } else if h < chance {
            l.ink_flat = 0.5;
        }
        l
    };
    // The Sun and its flare, over both.
    let flare = (-u.abs() / 260.0).exp();
    let spike = (-n.abs() / 70.0).exp();
    if (n.abs() < 3.6 && flare > 0.35) || (u.abs() < 3.6 && spike > 0.35) {
        out.sig_flat = out.sig_flat.max(if n.abs() < 3.6 { flare } else { spike });
        out.occlude = 1.0;
    }
    if sun_d <= 0.0 {
        out.sig_flat = 1.0;
        out.occlude = 1.0;
    }
    out
}

/// A black hole nearly edge-on to its disc. The disc's near side crosses
/// in front of the shadow; its far side, bent by gravity, arches over the
/// top; its underside shows as a thin arc below; a photon ring traces the
/// shadow's edge. The side turning towards us is brighter.
pub(super) fn black_hole(s: &Sample, w: f32) -> Layers {
    let (cx, cy) = (0.6 * w, 0.5 * LH);
    let shadow = 132.0;
    let (r_in, r_out) = (1.18 * shadow, 6.0 * shadow);
    let cos_i = 0.15_f32;
    let (x, y) = (s.x - cx, s.y - cy);
    let rho = x.hypot(y);
    // The disc's light at radius `r` and azimuth `(ca, sa)`, and how hot.
    let disc = |r: f32, ca: f32, sa: f32| -> (f32, f32) {
        if !(r_in * 0.9..=r_out).contains(&r) {
            return (0.0, 0.0);
        }
        let edge = smoothstep(r_in * 0.9, r_in * 1.06, r) * smoothstep(r_out, r_out * 0.55, r);
        let doppler = 1.0 - 0.3 * ca;
        // Streaks along the orbits, broken into arcs.
        let streak = 0.5 + 0.75 * noise3([r / 7.0, r * ca / 70.0, r * sa / 70.0], 0x0b1a);
        let v = 1.6 * edge * (r_in / r).powf(0.95) * doppler * streak;
        let heat = smoothstep(3.4 * r_in, 1.1 * r_in, r) * (0.6 + 0.5 * doppler);
        (v, heat)
    };
    // The near side, in front of everything.
    let (front, front_heat) = if y >= 0.0 {
        let r = x.hypot(y / cos_i);
        disc(r, x / r.max(1e-3), y / cos_i / r.max(1e-3))
    } else {
        (0.0, 0.0)
    };
    let (soft, heat, ring) = if front > 0.02 {
        (front, front_heat, 0.0)
    } else if rho < shadow {
        (0.0, 0.0, 0.0)
    } else if y < 0.0 {
        // The far side's image: disc radius `r` shows on an ellipse whose
        // height grows from the disc's tilt far out to a circle hugging
        // the shadow at the inner edge.
        let b = |r: f32| r * cos_i + r_in * (1.0 - cos_i);
        let g = |r: f32| sq(x / r) + sq(y / b(r)) - 1.0;
        let (mut lo, mut hi) = (r_in * 0.9, r_out);
        let (v, h) = if g(hi) > 0.0 || g(lo) < 0.0 {
            (0.0, 0.0)
        } else {
            for _ in 0..16 {
                let mid = 0.5 * (lo + hi);
                if g(mid) > 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let r = 0.5 * (lo + hi);
            let (v, h) = disc(r, x / r, y / b(r));
            (1.1 * v, h)
        };
        (v, h, 0.8 - 0.25 * x / rho)
    } else {
        // The underside's thin image, just outside the shadow below.
        let q = rho / shadow;
        let v = 0.9 * smoothstep(1.05, 1.1, q) * smoothstep(1.3, 1.14, q) * (1.0 - 0.3 * x / rho);
        (v, 0.9, 0.8 - 0.25 * x / rho)
    };
    let (sig, ink) = split_heat(s, soft, heat, 0.9);
    let mut out = Layers {
        sig,
        ink,
        occlude: if rho < shadow * 1.05 {
            1.0
        } else {
            smoothstep(0.06, 0.3, soft)
        },
        ..Default::default()
    };
    if ring > 0.0 && (rho - shadow * 1.03).abs() < 3.5 {
        out.sig_flat = ring;
        out.occlude = 1.0;
    }
    out
}

/// A comet: a square nucleus in a bright coma, a straight ion tail of fine
/// rays streaming away from the Sun, and a broad dust tail curving off it,
/// banded with striae.
pub(super) fn comet(s: &Sample, w: f32, rays: &[Ray], phases: &[f32; 4]) -> Layers {
    let (hx, hy) = (0.74 * w, 0.7 * LH);
    // The ion tail points straight away from the Sun, up and to the left.
    let axis = 3.62_f32;
    let (uy, ux) = axis.sin_cos();
    let (dx, dy) = (s.x - hx, s.y - hy);
    let r = dx.hypot(dy);
    let a = dx * ux + dy * uy;
    let p = -dx * uy + dy * ux;
    let ahead = a.max(0.0);
    // The coma, drawn out a little down the tail.
    let rc = (sq(a - (0.5 * ahead).min(50.0)) + sq(p)).sqrt();
    let coma = 1.1 * (-rc / 30.0).exp() + 0.55 * (-r / 95.0).exp() + 0.22 * (-r / 240.0).exp();
    // The dust tail bends away from the ion tail as it lags behind the
    // comet's orbit, broadening, sharp on its outer edge.
    let centre = -(0.22 * ahead + 0.0004 * sq(ahead));
    let width = 18.0 + 0.3 * ahead;
    let t = (p - centre) / width;
    let profile = if t < 0.0 {
        (-sq(t * 1.8)).exp()
    } else {
        (-sq(t * 0.7)).exp()
    };
    let striae = 1.0
        - 0.5 * smoothstep(200.0, 500.0, a) * sq((0.024 * (a + 0.9 * p) + phases[0]).sin()).powi(2);
    let dust = 1.45
        * profile
        * striae
        * (-ahead / 1000.0).exp()
        * smoothstep(-30.0, 40.0, a)
        * smoothstep(1500.0, 800.0, a);
    // The ion tail: fine rays fanning slightly from the head, kinked where
    // the solar wind gusts.
    let mut ion = 0.0_f32;
    let mut ray_core = 0.0_f32;
    for ray in rays {
        let (sa, ca) = (axis + ray.angle).sin_cos();
        let along = dx * ca + dy * sa;
        if along <= 20.0 {
            continue;
        }
        let kink = 0.02
            * along
            * (along * 0.004 + ray.bright * 9.0).sin()
            * smoothstep(300.0, 900.0, along);
        let across = (-dx * sa + dy * ca - kink).abs();
        let fade = smoothstep(ray.len, ray.len * 0.15, along) * ray.bright;
        ion = ion.max(0.75 * fade * (-across / (6.0 + 0.012 * along)).exp());
        if across < 3.7 {
            ray_core = ray_core.max(fade);
        }
    }
    let ion_glow = 0.45
        * (-sq(p / (14.0 + 0.05 * ahead))).exp()
        * (-ahead / 900.0).exp()
        * smoothstep(-10.0, 60.0, a);
    let warm = coma.max(dust);
    let heat = smoothstep(0.2, 0.6, coma) + 1.1 * (-ahead / 520.0).exp() * profile;
    let (sig, ink) = split_heat(s, warm, heat, 0.9);
    let cool = ion.max(ion_glow);
    let core = (dx.abs().max(dy.abs()) - 7.0) <= 0.0;
    Layers {
        sig: if core { 1.0 } else { sig },
        ink: ink.max(cool),
        sig_flat: if core { 1.0 } else { 0.0 },
        ink_flat: if ray_core > 0.3 {
            0.4 + 0.55 * ray_core
        } else {
            0.0
        },
        occlude: smoothstep(0.06, 0.3, warm.max(cool)),
    }
}
