//! The app icon for the tray and toasts, and the taskbar's unread badge, drawn
//! with resvg and handed to Windows as icons or PNGs.

use resvg::{tiny_skia, usvg};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

const FULL: &str = include_str!("../../../../../assets/icons/filamentmail.svg");

/// The drawings made for each size, smallest first; the full design for larger.
const DRAWINGS: [(&str, u32); 5] = [
    (
        include_str!("../../../../../assets/icons/filamentmail-16.svg"),
        16,
    ),
    (
        include_str!("../../../../../assets/icons/filamentmail-22.svg"),
        22,
    ),
    (
        include_str!("../../../../../assets/icons/filamentmail-24.svg"),
        24,
    ),
    (
        include_str!("../../../../../assets/icons/filamentmail-32.svg"),
        32,
    ),
    (
        include_str!("../../../../../assets/icons/filamentmail-48.svg"),
        48,
    ),
];

/// The drawing for an icon `size` pixels wide: the one made for the smallest size
/// at least that large, so it is only ever scaled down.
fn drawing(size: u32) -> &'static str {
    DRAWINGS
        .iter()
        .find(|(_, s)| *s >= size)
        .map_or(FULL, |(svg, _)| *svg)
}

/// The app icon at `size` pixels, as straight (not premultiplied) RGBA.
pub fn app_icon_rgba(size: u32) -> Option<Vec<u8>> {
    render_rgba(drawing(size), size, &usvg::Options::default())
}

/// The full design as a PNG, for toasts.
pub fn app_icon_png(size: u32) -> Option<Vec<u8>> {
    let rgba = render_rgba(FULL, size, &usvg::Options::default())?;
    let image = image::RgbaImage::from_raw(size, size, rgba)?;
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// Renders `svg` into a square of `size` pixels as straight RGBA.
pub fn render_rgba(svg: &str, size: u32, options: &usvg::Options) -> Option<Vec<u8>> {
    let tree = usvg::Tree::from_str(svg, options).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
    let s = tree.size();
    let scale = size as f32 / s.width().max(s.height());
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for px in pixmap.pixels() {
        let c = px.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Some(rgba)
}

/// An icon from straight RGBA pixels, `size` square. Destroy it with
/// `DestroyIcon`.
pub fn hicon(rgba: &[u8], size: u32) -> Option<HICON> {
    if rgba.len() != (size * size * 4) as usize {
        return None;
    }
    let side = size as i32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            // Negative: rows run top to bottom.
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(color.into());
            return None;
        }
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, rgba.len());
        let (dst, _) = pixels.as_chunks_mut::<4>();
        let (src, _) = rgba.as_chunks::<4>();
        for (dst, &[r, g, b, a]) in dst.iter_mut().zip(src) {
            *dst = [b, g, r, a];
        }
        // With an alpha channel the mask is unused, but it must exist.
        let mask_bits = vec![0u8; ((side as usize).div_ceil(16) * 2) * size as usize];
        let mask = CreateBitmap(side, side, 1, 1, Some(mask_bits.as_ptr() as *const _));
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

    #[test]
    fn each_size_uses_the_drawing_made_for_it_or_the_next_larger() {
        assert_eq!(drawing(16), DRAWINGS[0].0);
        assert_eq!(drawing(20), DRAWINGS[1].0);
        assert_eq!(drawing(24), DRAWINGS[2].0);
        assert_eq!(drawing(40), DRAWINGS[4].0);
        assert_eq!(drawing(64), FULL);
    }

    #[test]
    fn the_icon_renders_at_tray_sizes_and_as_a_png() {
        for size in [16, 20, 24, 32, 40, 64] {
            let rgba = app_icon_rgba(size).expect("rendered");
            assert_eq!(rgba.len(), (size * size * 4) as usize);
            assert!(rgba.chunks(4).any(|p| p[3] > 0), "{size}px icon is empty");
            let icon = hicon(&rgba, size).expect("an icon");
            unsafe { DestroyIcon(icon).unwrap() };
        }
        assert!(hicon(&[0; 4], 16).is_none(), "wrong length");
        let png = app_icon_png(128).expect("a PNG");
        assert_eq!(&png[1..4], b"PNG");
    }
}
