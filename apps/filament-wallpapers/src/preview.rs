//! The preview's images, rendered off the UI thread: the whole wallpaper
//! shrunk to fit the pane, or a pane-sized piece of it at its real size.

use wallpaper_core::{Recipe, Region, downscale, render_bgra, render_bgra_region};

/// Above this many pixels a fit preview is drawn from a smaller render
/// than the wallpaper's own, which would take long and much memory.
const MAX_SOURCE_PIXELS: u64 = 40_000_000;

/// What thumbnails are rendered at before they are shrunk: a desktop size,
/// so they show the dots as a screen would.
pub const THUMB_SOURCE: (u32, u32) = (1920, 1200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The whole wallpaper, shrunk to fit.
    Fit,
    /// One device pixel per pixel of the wallpaper.
    Actual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The whole wallpaper, shrunk to this many device pixels.
    Fit { w: u32, h: u32 },
    /// This piece of the wallpaper at its own size.
    Actual(Region),
}

/// One preview image: which recipe (by its generation), at which size, and
/// what part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job {
    pub generation: u64,
    pub size: (u32, u32),
    pub target: Target,
}

/// The size, never larger than 1:1, at which a `w` x `h` wallpaper fits in
/// `pane_w` x `pane_h` device pixels.
pub fn fit_size(w: u32, h: u32, pane_w: u32, pane_h: u32) -> (u32, u32) {
    let s = (pane_w as f64 / w as f64)
        .min(pane_h as f64 / h as f64)
        .min(1.0);
    (
        ((w as f64 * s).round() as u32).max(1),
        ((h as f64 * s).round() as u32).max(1),
    )
}

/// The size a fit preview is rendered at before it is shrunk.
pub fn source_size(w: u32, h: u32) -> (u32, u32) {
    let pixels = w as u64 * h as u64;
    if pixels <= MAX_SOURCE_PIXELS {
        return (w, h);
    }
    let f = (MAX_SOURCE_PIXELS as f64 / pixels as f64).sqrt();
    (
        ((w as f64 * f) as u32).max(1),
        ((h as f64 * f) as u32).max(1),
    )
}

/// The furthest the centre of a 1:1 view can go towards each edge, as
/// fractions of the wallpaper, so the view stays on it.
fn centre_range(len: u32, view: u32) -> (f32, f32) {
    let half = view.min(len) as f32 / 2.0 / len as f32;
    (half, 1.0 - half)
}

/// `centre` kept where a `pane_w` x `pane_h` view of a `w` x `h`
/// wallpaper stays on it.
pub fn clamp_centre(centre: (f32, f32), w: u32, h: u32, pane_w: u32, pane_h: u32) -> (f32, f32) {
    let (x0, x1) = centre_range(w, pane_w);
    let (y0, y1) = centre_range(h, pane_h);
    (centre.0.clamp(x0, x1), centre.1.clamp(y0, y1))
}

/// The piece of a `w` x `h` wallpaper a pane of `pane_w` x `pane_h` device
/// pixels shows at 1:1, centred on `centre` (fractions of the wallpaper).
pub fn actual_region(w: u32, h: u32, pane_w: u32, pane_h: u32, centre: (f32, f32)) -> Region {
    let rw = pane_w.clamp(1, w);
    let rh = pane_h.clamp(1, h);
    let x = (centre.0 * w as f32 - rw as f32 / 2.0)
        .round()
        .clamp(0.0, (w - rw) as f32) as u32;
    let y = (centre.1 * h as f32 - rh as f32 / 2.0)
        .round()
        .clamp(0.0, (h - rh) as f32) as u32;
    Region { x, y, w: rw, h: rh }
}

/// The BGRA pixels of `job` for `recipe`, with their width and height.
pub fn render(recipe: &Recipe, job: Job) -> (u32, u32, Vec<u8>) {
    let (w, h) = job.size;
    match job.target {
        Target::Fit { w: dw, h: dh } => {
            let (sw, sh) = source_size(w, h);
            let full = render_bgra(recipe, sw, sh);
            (dw, dh, downscale(&full, sw, sh, dw, dh))
        }
        Target::Actual(region) => (region.w, region.h, render_bgra_region(recipe, w, h, region)),
    }
}

/// A thumbnail of `recipe`, `w` x `h` BGRA pixels.
pub fn thumbnail(recipe: &Recipe, w: u32, h: u32) -> Vec<u8> {
    let (sw, sh) = THUMB_SOURCE;
    downscale(&render_bgra(recipe, sw, sh), sw, sh, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_never_enlarges() {
        assert_eq!(fit_size(3840, 2160, 1200, 900), (1200, 675));
        assert_eq!(fit_size(1080, 2400, 1200, 900), (405, 900));
        assert_eq!(fit_size(800, 600, 1200, 900), (800, 600));
        assert_eq!(fit_size(16384, 10, 100, 100), (100, 1));
    }

    #[test]
    fn huge_wallpapers_preview_from_a_smaller_render() {
        assert_eq!(source_size(3840, 2160), (3840, 2160));
        let (w, h) = source_size(16384, 16384);
        assert!(w as u64 * h as u64 <= MAX_SOURCE_PIXELS);
        assert_eq!(w, h);
    }

    #[test]
    fn the_actual_view_stays_on_the_wallpaper() {
        let r = actual_region(3840, 2160, 1000, 800, (0.5, 0.5));
        assert_eq!(
            r,
            Region {
                x: 1420,
                y: 680,
                w: 1000,
                h: 800
            }
        );
        let r = actual_region(3840, 2160, 1000, 800, (0.0, 1.0));
        assert_eq!((r.x, r.y), (0, 1360));
        // A pane bigger than the wallpaper shows all of it.
        let r = actual_region(640, 480, 1000, 800, (0.9, 0.1));
        assert_eq!(r, Region::full(640, 480));
        let c = clamp_centre((-3.0, 0.5), 3840, 2160, 1000, 800);
        assert!((c.0 - 500.0 / 3840.0).abs() < 1e-6 && c.1 == 0.5);
    }

    #[test]
    fn jobs_render_at_their_sizes() {
        let recipe = Recipe::default();
        let job = |target| Job {
            generation: 1,
            size: (640, 400),
            target,
        };
        let (w, h, px) = render(&recipe, job(Target::Fit { w: 160, h: 100 }));
        assert_eq!((w, h, px.len()), (160, 100, 160 * 100 * 4));
        let region = Region {
            x: 100,
            y: 50,
            w: 200,
            h: 120,
        };
        let (w, h, px) = render(&recipe, job(Target::Actual(region)));
        assert_eq!((w, h, px.len()), (200, 120, 200 * 120 * 4));
        assert_eq!(thumbnail(&recipe, 36, 22).len(), 36 * 22 * 4);
    }
}
