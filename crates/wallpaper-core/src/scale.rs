//! Shrinking rendered wallpapers for previews and thumbnails.
//!
//! Each output pixel is the mean, in linear light, of the source pixels it
//! covers, so a dot field shrinks into the texture it makes from a distance
//! rather than into dots of the wrong size.

/// Each output index's first source index and the weights of the source
/// indices from there, which sum to 1.
fn taps(src: u32, dst: u32) -> Vec<(usize, Vec<f32>)> {
    let ratio = src as f64 / dst as f64;
    (0..dst)
        .map(|i| {
            let a = i as f64 * ratio;
            let b = ((i + 1) as f64 * ratio).min(src as f64);
            let first = (a.floor() as usize).min(src as usize - 1);
            let last = (b.ceil() as usize).clamp(first + 1, src as usize);
            let span = (b - a).max(f64::EPSILON);
            let weights = (first..last)
                .map(|s| {
                    let covered = b.min(s as f64 + 1.0) - a.max(s as f64);
                    (covered.max(0.0) / span) as f32
                })
                .collect();
            (first, weights)
        })
        .collect()
}

fn to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Entries in the table that turns linear light back into sRGB bytes.
const ENCODE_STEPS: usize = 4096;

fn encode_table() -> Vec<u8> {
    (0..ENCODE_STEPS)
        .map(|i| {
            let l = i as f32 / (ENCODE_STEPS - 1) as f32;
            let c = if l <= 0.003_130_8 {
                l * 12.92
            } else {
                1.055 * l.powf(1.0 / 2.4) - 0.055
            };
            (c * 255.0).round().clamp(0.0, 255.0) as u8
        })
        .collect()
}

/// `src`, `sw` x `sh` pixels of 4 bytes whose first three are colour (BGRA
/// or RGBA) and whose last is alpha, resampled to `dw` x `dh`. Meant for
/// shrinking; growing repeats pixels.
pub fn downscale(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    assert_eq!(src.len(), sw as usize * sh as usize * 4, "source size");
    let (dw, dh) = (dw.max(1), dh.max(1));
    if (sw, sh) == (dw, dh) || sw == 0 || sh == 0 {
        return if sw == 0 || sh == 0 {
            vec![0; dw as usize * dh as usize * 4]
        } else {
            src.to_vec()
        };
    }
    let xt = taps(sw, dw);
    let yt = taps(sh, dh);
    let decode: Vec<f32> = (0..=255).map(to_linear).collect();
    let encode = encode_table();
    let row_bytes = dw as usize * 4;
    let src_row_bytes = sw as usize * 4;
    let mut out = vec![0u8; row_bytes * dh as usize];
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16);
    let rows_per = (dh as usize).div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (chunk_i, chunk) in out.chunks_mut(rows_per * row_bytes).enumerate() {
            let (xt, yt, decode, encode) = (&xt, &yt, &decode, &encode);
            s.spawn(move || {
                let mut acc = vec![0f32; row_bytes];
                for (r, out_row) in chunk.chunks_mut(row_bytes).enumerate() {
                    let (y0, wy) = &yt[chunk_i * rows_per + r];
                    acc.fill(0.0);
                    for (k, &wyk) in wy.iter().enumerate() {
                        let row = &src[(y0 + k) * src_row_bytes..][..src_row_bytes];
                        for (x, (x0, wx)) in xt.iter().enumerate() {
                            let mut px = [0f32; 4];
                            for (j, &w) in wx.iter().enumerate() {
                                let p = &row[(x0 + j) * 4..][..4];
                                px[0] += decode[p[0] as usize] * w;
                                px[1] += decode[p[1] as usize] * w;
                                px[2] += decode[p[2] as usize] * w;
                                px[3] += p[3] as f32 * w;
                            }
                            let a = &mut acc[x * 4..][..4];
                            for c in 0..4 {
                                a[c] += px[c] * wyk;
                            }
                        }
                    }
                    for (px, a) in out_row
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(acc.as_chunks::<4>().0)
                    {
                        for c in 0..3 {
                            let i = (a[c] * (ENCODE_STEPS - 1) as f32).round();
                            px[c] = encode[(i as usize).min(ENCODE_STEPS - 1)];
                        }
                        px[3] = a[3].round().clamp(0.0, 255.0) as u8;
                    }
                }
            });
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        px.repeat((w * h) as usize)
    }

    #[test]
    fn taps_cover_each_output_exactly_once() {
        for (src, dst) in [(3840, 1200), (100, 7), (5, 5), (7, 3), (3, 8)] {
            let t = taps(src, dst);
            assert_eq!(t.len(), dst as usize);
            for (first, w) in &t {
                let sum: f32 = w.iter().sum();
                assert!((sum - 1.0).abs() < 1e-4, "{src}->{dst}: {sum}");
                assert!(first + w.len() <= src as usize);
            }
        }
    }

    #[test]
    fn flat_colour_stays_flat() {
        let src = solid(97, 61, [12, 200, 91, 255]);
        let out = downscale(&src, 97, 61, 13, 8);
        assert_eq!(out.len(), 13 * 8 * 4);
        for px in out.as_chunks::<4>().0 {
            assert_eq!(*px, [12, 200, 91, 255]);
        }
    }

    #[test]
    fn half_lit_mixes_in_linear_light() {
        // Alternate black and white columns, halved: mid-grey in linear
        // light, which is sRGB 188, not 128.
        let mut src = Vec::new();
        for _y in 0..4 {
            for x in 0..8 {
                let v = if x % 2 == 0 { 0 } else { 255 };
                src.extend([v, v, v, 255]);
            }
        }
        let out = downscale(&src, 8, 4, 4, 2);
        for px in out.as_chunks::<4>().0 {
            assert!((186..=190).contains(&px[0]), "{px:?}");
        }
    }

    #[test]
    fn same_size_is_a_copy() {
        let src: Vec<u8> = (0..4 * 6 * 4).map(|i| i as u8).collect();
        assert_eq!(downscale(&src, 4, 6, 4, 6), src);
    }
}
