//! Filament Wallpapers' renderer, without any UI.
//!
//! A wallpaper is drawn entirely in the Braille dot field Filament's apps
//! show behind their windows: a scalar field is sampled at every dot of a
//! true 2x4 Braille cell grid and turned into dots by ordered dithering.
//! A [`Recipe`] pairs a [`Foreground`] (the subject) with a [`Background`]
//! (an ambient field), a [`Palette`] and the dots' size and grid, and
//! [`render`] draws it at any size.

pub mod background;
pub mod field;
pub mod foreground;
pub mod palette;
pub mod recipe;
mod render;
mod scale;

pub use background::{Background, BackgroundSpec, BgParam, Fade, Tone};
pub use foreground::{Foreground, ForegroundSpec};
pub use palette::{Hsl, Palette, Rgb};
pub use recipe::{DotSpec, Recipe, limits};
pub use render::{Region, render, render_bgra, render_bgra_region};
pub use scale::downscale;

use anyhow::Context;
use image::ImageEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use std::path::Path;

/// Common screen sizes, the first few being what the original wallpapers
/// were rendered at.
pub const SIZES: [(&str, u32, u32); 9] = [
    ("4K", 3840, 2160),
    ("QHD", 2560, 1440),
    ("Full HD", 1920, 1080),
    ("WQXGA", 2560, 1600),
    ("WUXGA", 1920, 1200),
    ("Ultrawide", 3440, 1440),
    ("5K", 5120, 2880),
    ("MacBook", 2880, 1800),
    ("Phone", 1080, 2400),
];

/// The largest side [`render`] is asked for by the app and the command
/// line: beyond 8K the dots no longer fit in memory comfortably.
pub const MAX_SIDE: u32 = 16384;

/// Parses `WxH` (or `W×H`).
pub fn parse_size(s: &str) -> Option<(u32, u32)> {
    let s = s.trim().to_lowercase().replace('×', "x");
    let (w, h) = s.split_once('x')?;
    let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    ((1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h)).then_some((w, h))
}

/// Encodes `recipe` at `width` x `height` as a PNG.
pub fn render_png(recipe: &Recipe, width: u32, height: u32) -> anyhow::Result<Vec<u8>> {
    let img = render(recipe, width, height);
    let mut out = Vec::new();
    // The images are mostly flat runs of a few colours, which the adaptive
    // filter and best compression squeeze to a few hundred kilobytes at 4K.
    PngEncoder::new_with_quality(&mut out, CompressionType::Best, FilterType::Adaptive)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )?;
    Ok(out)
}

/// Renders `recipe` at `width` x `height` and saves it as a PNG at `path`.
pub fn save_png(recipe: &Recipe, width: u32, height: u32, path: &Path) -> anyhow::Result<()> {
    let png = render_png(recipe, width, height)?;
    write_atomically(path, &png)
}

/// Writes `bytes` to a temporary file beside `path` and renames it over
/// `path`, so a reader never sees half a file.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .with_context(|| format!("{} is not a file name", path.display()))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| {
        let _ = std::fs::remove_file(&tmp);
        format!("writing {}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_parse() {
        assert_eq!(parse_size("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_size(" 3440 X 1440 "), Some((3440, 1440)));
        assert_eq!(parse_size("1080×2400"), Some((1080, 2400)));
        assert_eq!(parse_size("0x100"), None);
        assert_eq!(parse_size("100000x100"), None);
        assert_eq!(parse_size("wide"), None);
        for (_, w, h) in SIZES {
            assert_eq!(parse_size(&format!("{w}x{h}")), Some((w, h)));
        }
    }

    #[test]
    fn png_round_trips() {
        let recipe = Recipe::preset("ripple").unwrap();
        let png = render_png(&recipe, 320, 200).unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(decoded, render(&recipe, 320, 200));
    }
}
