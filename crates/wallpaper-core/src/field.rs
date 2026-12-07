//! The Braille dot field every wallpaper is drawn in, and the small numeric
//! helpers the effects share.
//!
//! Geometry and opacities follow filament-ui's `BrailleField` tokens: 2px
//! dots on a 4px pitch, 3px between cells (an 11 x 19 cell at 1x), snapped
//! to whole device pixels; unlit dots at 0.09, ink lit at 0.32/0.58/0.92 and
//! the accent at 0.30/0.62/1.0. Soft values are turned into dots by 4x4
//! Bayer ordered dithering, as the field does.

/// Logical length of a wallpaper's shorter side. Effects are laid out on a
/// sheet this tall (in landscape), so their frequencies, written for 1x
/// pixels, read the same at every output size.
pub const SHEET: f32 = 1080.0;

pub const ALPHA_UNLIT: f32 = 0.09;
pub const ALPHA_LIT: [f32; 3] = [0.32, 0.58, 0.92];
pub const ALPHA_SIG: [f32; 3] = [0.30, 0.62, 1.0];

/// Lit threshold for strokes and points drawn without dithering: dithering
/// would break up thin lines and single dots.
pub const FLAT_THRESHOLD: f32 = 0.35;

const BAYER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
/// A second, decorrelated ordering, for dithering between the accent and ink.
const BAYER2: [u8; 16] = [10, 2, 8, 0, 6, 14, 4, 12, 9, 1, 11, 3, 5, 13, 7, 15];

/// Per-dot threshold in (0, 1) from the field's 4x4 ordered-dither matrix.
#[inline]
pub fn bayer(gx: u32, gy: u32) -> f32 {
    (BAYER[((gy & 3) * 4 + (gx & 3)) as usize] as f32 + 0.5) / 16.0
}

/// Like [`bayer`], from the decorrelated matrix used to split accent from ink.
#[inline]
pub fn bayer2(gx: u32, gy: u32) -> f32 {
    (BAYER2[((gy & 3) * 4 + (gx & 3)) as usize] as f32 + 0.5) / 16.0
}

/// Dot geometry in device pixels, snapped like filament-ui's
/// `DeviceGeometry`, so every dot is the same size and every gap the same
/// width at any scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub dot: u32,
    pub pitch: u32,
    pub gap: u32,
}

impl Geometry {
    pub fn for_scale(scale: f32) -> Self {
        let s = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let dot = (2.0 * s).round().max(1.0) as u32;
        let pitch = ((4.0 * s).round() as u32).max(dot + 1);
        let gap = (3.0 * s).round() as u32;
        Self { dot, pitch, gap }
    }

    pub fn cell_w(self) -> u32 {
        2 * self.pitch + self.gap
    }

    pub fn cell_h(self) -> u32 {
        4 * self.pitch + self.gap
    }
}

/// filament-ui's integer hash (lowbias32).
#[inline]
pub fn hash32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

/// Uniform `[0, 1)` from the top 24 bits of a hash.
#[inline]
pub fn unit(h: u32) -> f32 {
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Hermite step from `e0` to `e1`; `e0 > e1` steps down.
#[inline]
pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub fn sq(x: f32) -> f32 {
    x * x
}

/// A star's brightness in `[0, 1]` at `t`: a smooth rise and fall at a rate
/// and phase taken from `seed`.
#[inline]
pub fn twinkle(t: f32, seed: u32) -> f32 {
    let rate = 0.12 + 0.35 * (seed & 255) as f32 / 255.0;
    let phase = ((seed >> 8) & 255) as f32 / 256.0;
    let p = t * rate + phase;
    let tri = 1.0 - (2.0 * (p - p.floor()) - 1.0).abs();
    tri * tri * (3.0 - 2.0 * tri)
}

/// Smooth value noise in about `[0, 1]`, one lattice cell per unit.
pub fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (ix, iy) = (x0 as i32 as u32, y0 as i32 as u32);
    let corner = |dx: u32, dy: u32| {
        unit(hash32(
            ix.wrapping_add(dx).wrapping_mul(0x9e37_79b9)
                ^ iy.wrapping_add(dy).wrapping_mul(0x85eb_ca6b)
                ^ seed.wrapping_mul(0xc2b2_ae35),
        ))
    };
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let top = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * sx;
    let bottom = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * sx;
    top + (bottom - top) * sy
}

/// Four octaves of [`value_noise`], in about `[0, 1]`.
pub fn fbm(x: f32, y: f32, seed: u32) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let (mut x, mut y) = (x, y);
    for octave in 0..4u32 {
        sum += amp * value_noise(x, y, seed.wrapping_add(octave * 101));
        // Rotate each octave a little so the lattice never lines up.
        (x, y) = (x * 1.6 + y * 1.2 + 17.0, -x * 1.2 + y * 1.6 + 31.0);
        amp *= 0.5;
    }
    sum / 0.9375
}

/// A small deterministic generator (SplitMix64) for the shapes effects draw
/// at random, so a recipe's seed always draws the same picture.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }

    /// Uniform in `0..n`.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }

    pub fn chance(&mut self, p: f32) -> bool {
        self.f32() < p
    }
}

/// Values on a grid of square cells over part of a sheet, for effects that
/// draw by tracing curves or counting points rather than by a formula per
/// dot. Outside the grid every value is zero.
#[derive(Debug, Clone)]
pub(crate) struct Raster {
    x0: f32,
    y0: f32,
    cell: f32,
    w: usize,
    h: usize,
    v: Vec<f32>,
}

impl Raster {
    /// A grid of `cell`-sized cells covering `x0..x1` across and `y0..y1`
    /// down.
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32, cell: f32) -> Self {
        let w = ((x1 - x0) / cell).ceil().clamp(1.0, 8192.0) as usize;
        let h = ((y1 - y0) / cell).ceil().clamp(1.0, 8192.0) as usize;
        Self {
            x0,
            y0,
            cell,
            w,
            h,
            v: vec![0.0; w * h],
        }
    }

    /// Whether `(x, y)` is on the grid.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.index(x, y).is_some()
    }

    fn index(&self, x: f32, y: f32) -> Option<usize> {
        let cx = ((x - self.x0) / self.cell).floor();
        let cy = ((y - self.y0) / self.cell).floor();
        (cx >= 0.0 && cy >= 0.0 && cx < self.w as f32 && cy < self.h as f32)
            .then(|| cy as usize * self.w + cx as usize)
    }

    /// The value of the cell under `(x, y)`.
    pub fn get(&self, x: f32, y: f32) -> f32 {
        self.index(x, y).map_or(0.0, |i| self.v[i])
    }

    /// The value at `(x, y)`, interpolated between the four nearest cell
    /// centres.
    pub fn get_smooth(&self, x: f32, y: f32) -> f32 {
        let fx = (x - self.x0) / self.cell - 0.5;
        let fy = (y - self.y0) / self.cell - 0.5;
        if !(fx > -1.0 && fy > -1.0 && fx < self.w as f32 && fy < self.h as f32) {
            return 0.0;
        }
        let (ix, iy) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - ix, fy - iy);
        let at = |cx: f32, cy: f32| {
            if cx < 0.0 || cy < 0.0 || cx >= self.w as f32 || cy >= self.h as f32 {
                0.0
            } else {
                self.v[cy as usize * self.w + cx as usize]
            }
        };
        let top = at(ix, iy) + (at(ix + 1.0, iy) - at(ix, iy)) * tx;
        let bottom = at(ix, iy + 1.0) + (at(ix + 1.0, iy + 1.0) - at(ix, iy + 1.0)) * tx;
        top + (bottom - top) * ty
    }

    /// Adds `v` to the cell under `(x, y)`.
    pub fn add(&mut self, x: f32, y: f32, v: f32) {
        if let Some(i) = self.index(x, y) {
            self.v[i] += v;
        }
    }

    /// Raises every cell whose centre lies within `r` of `(x, y)` to at
    /// least `v`.
    pub fn stamp(&mut self, x: f32, y: f32, r: f32, v: f32) {
        let c = self.cell;
        let lo = |p: f32, o: f32| ((p - r - o) / c - 0.5).ceil().max(0.0);
        let hi = |p: f32, o: f32, n: usize| ((p + r - o) / c - 0.5).floor().min(n as f32 - 1.0);
        let (x_lo, x_hi) = (lo(x, self.x0), hi(x, self.x0, self.w));
        let (y_lo, y_hi) = (lo(y, self.y0), hi(y, self.y0, self.h));
        if !(x_lo <= x_hi && y_lo <= y_hi) {
            return;
        }
        for cy in y_lo as usize..=y_hi as usize {
            let py = self.y0 + (cy as f32 + 0.5) * c;
            for cx in x_lo as usize..=x_hi as usize {
                let px = self.x0 + (cx as f32 + 0.5) * c;
                if sq(px - x) + sq(py - y) <= r * r {
                    let cell = &mut self.v[cy * self.w + cx];
                    *cell = cell.max(v);
                }
            }
        }
    }

    /// Averages every cell with its eight neighbours.
    pub fn blur(&mut self) {
        let (w, h) = (self.w, self.h);
        let mut out = vec![0.0; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0.0;
                for yy in y.saturating_sub(1)..(y + 2).min(h) {
                    for xx in x.saturating_sub(1)..(x + 2).min(w) {
                        sum += self.v[yy * w + xx];
                    }
                }
                out[y * w + x] = sum / 9.0;
            }
        }
        self.v = out;
    }

    /// Every cell's value, row by row.
    pub fn values_mut(&mut self) -> &mut [f32] {
        &mut self.v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_matches_the_field_tokens() {
        let g = Geometry::for_scale(1.0);
        assert_eq!((g.dot, g.pitch, g.gap), (2, 4, 3));
        assert_eq!((g.cell_w(), g.cell_h()), (11, 19));
        let g = Geometry::for_scale(2.0);
        assert_eq!((g.dot, g.pitch, g.gap), (4, 8, 6));
        // Tiny scales still leave a gap between dots.
        let g = Geometry::for_scale(0.2);
        assert!(g.pitch > g.dot);
        assert_eq!(Geometry::for_scale(f32::NAN), Geometry::for_scale(1.0));
    }

    #[test]
    fn bayer_thresholds_cover_the_unit_interval() {
        let mut seen: Vec<f32> = (0..4)
            .flat_map(|y| (0..4).map(move |x| bayer(x, y)))
            .collect();
        seen.sort_by(f32::total_cmp);
        for (i, v) in seen.iter().enumerate() {
            assert!((v - (i as f32 + 0.5) / 16.0).abs() < 1e-6);
        }
        assert_ne!(bayer(0, 0), bayer2(0, 0));
    }

    #[test]
    fn noise_stays_in_range_and_is_deterministic() {
        for i in 0..500 {
            let (x, y) = (i as f32 * 0.37 - 40.0, i as f32 * 0.11 + 3.0);
            let n = fbm(x, y, 7);
            assert!((0.0..=1.0).contains(&n), "{n}");
            assert_eq!(n, fbm(x, y, 7));
        }
        let mut a = Rng::new(3);
        let mut b = Rng::new(3);
        assert_eq!(a.next_u64(), b.next_u64());
        assert!((0.0..1.0).contains(&a.f32()));
    }

    #[test]
    fn rasters_stamp_and_read_back() {
        let mut r = Raster::new(-10.0, -10.0, 50.0, 30.0, 2.0);
        r.stamp(10.0, 10.0, 4.0, 0.8);
        r.stamp(10.0, 10.0, 2.0, 0.5);
        assert_eq!(r.get(10.0, 10.0), 0.8);
        assert_eq!(r.get(10.0, 15.0), 0.0);
        assert_eq!(r.get(-30.0, 10.0), 0.0);
        assert!(r.get_smooth(10.0, 10.0) > 0.7);
        assert!(!r.contains(51.0, 0.0) && r.contains(49.0, 29.0));
        // Stamps over an edge keep to the grid.
        r.stamp(-10.0, 29.0, 6.0, 1.0);
        assert_eq!(r.get(-9.0, 29.0), 1.0);
        r.add(0.0, 0.0, 2.0);
        r.add(0.5, 0.5, 2.0);
        assert_eq!(r.get(0.0, 0.0), 4.0);
    }
}
