//! Pure tile geometry for the tiled HTML raster.
//!
//! The document is cut into horizontal strips of [`TILE_PX`] device pixels.
//! Tile `i` covers device rows `i * TILE_PX .. min((i + 1) * TILE_PX, total)`,
//! so tile boundaries are always pixel aligned regardless of the scale factor.

/// Height of one tile in device pixels.
pub const TILE_PX: u32 = 512;

/// Identifies one laid-out configuration of a document. Tiles rendered for one
/// key are geometrically meaningless for another (different width, scale,
/// zoom or fit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayoutKey {
    /// Width of the pane, in device pixels.
    pub phys_w: u32,
    pub scale_milli: u32,
    /// The user's zoom.
    pub zoom_milli: u32,
    /// How much an email wider than the pane is shrunk to fit it (1000: not
    /// at all). Applies on top of the user's zoom.
    pub fit_milli: u32,
    /// Width of the tiles in device pixels: the pane's, or the content's
    /// when it still overflows the pane and scrolls sideways.
    pub raster_w: u32,
}

impl LayoutKey {
    pub fn new(width_css: f32, scale: f32, zoom: f32) -> Self {
        let phys_w = phys_width(width_css, scale);
        Self {
            phys_w,
            scale_milli: (scale * 1000.0).round().max(1.0) as u32,
            zoom_milli: (zoom * 1000.0).round().max(1.0) as u32,
            fit_milli: 1000,
            raster_w: phys_w,
        }
    }

    /// The key as the UI asked for it: no fit, tiles as wide as the pane.
    pub fn requested(self) -> Self {
        Self {
            fit_milli: 1000,
            raster_w: self.phys_w,
            ..self
        }
    }

    /// This key shrunk by `fit`, rounded down so the layout is never narrower
    /// than the content the fit was measured from.
    pub fn with_fit(self, fit: f32) -> Self {
        Self {
            fit_milli: (fit * 1000.0).floor().clamp(1.0, 1000.0) as u32,
            ..self
        }
    }

    pub fn with_raster_w(self, raster_w: u32) -> Self {
        Self {
            raster_w: raster_w.max(self.phys_w),
            ..self
        }
    }

    pub fn scale(self) -> f32 {
        self.scale_milli as f32 / 1000.0
    }

    /// CSS px to logical px: the user's zoom times the fit.
    pub fn zoom(self) -> f32 {
        self.zoom_milli as f32 / 1000.0 * self.fit()
    }

    pub fn fit(self) -> f32 {
        self.fit_milli as f32 / 1000.0
    }

    /// Width the document is laid out at, in CSS px.
    pub fn layout_w(self) -> f32 {
        self.phys_w as f32 / (self.scale() * self.zoom())
    }

    /// Width of the tiles in logical px.
    pub fn raster_w_css(self) -> f32 {
        self.raster_w as f32 / self.scale()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileGeom {
    pub index: u32,
    pub y_px: u32,
    pub h_px: u32,
}

impl TileGeom {
    pub fn y_css(self, scale: f32) -> f32 {
        self.y_px as f32 / scale
    }

    pub fn h_css(self, scale: f32) -> f32 {
        self.h_px as f32 / scale
    }
}

pub fn phys_width(width_css: f32, scale: f32) -> u32 {
    (width_css * scale).round().clamp(1.0, u16::MAX as f32) as u32
}

/// Total document height in device pixels.
pub fn total_px(content_h_css: f32, scale: f32) -> u32 {
    (content_h_css.max(0.0) * scale).ceil().max(1.0) as u32
}

pub fn tile_count(total_px: u32) -> u32 {
    total_px.div_ceil(TILE_PX)
}

pub fn tile_geom(index: u32, total_px: u32) -> Option<TileGeom> {
    let y_px = index.checked_mul(TILE_PX)?;
    if y_px >= total_px {
        return None;
    }
    Some(TileGeom {
        index,
        y_px,
        h_px: (total_px - y_px).min(TILE_PX),
    })
}

/// Inclusive range of tile indices intersecting the CSS-pixel range
/// `[top, bottom)`, clamped to the document. `None` if the range is empty or
/// entirely outside the document.
pub fn tiles_for_range(top_css: f32, bottom_css: f32, scale: f32, total_px: u32) -> Option<(u32, u32)> {
    let doc_bottom = total_px as f32;
    let top = (top_css * scale).max(0.0);
    let bottom = (bottom_css * scale).min(doc_bottom);
    if !(bottom > top) || top >= doc_bottom {
        return None;
    }
    let first = (top / TILE_PX as f32).floor() as u32;
    // `bottom` is exclusive: a range ending exactly on a tile boundary does not
    // touch the next tile.
    let last = ((bottom.ceil() as u32).saturating_sub(1)) / TILE_PX;
    let last = last.min(tile_count(total_px).saturating_sub(1));
    Some((first, last.max(first)))
}

/// Grow a visible range by `screens` viewport heights on each side, clamped to
/// `[0, content_h]`.
pub fn expand_range(visible: (f32, f32), screens: f32, content_h: f32) -> (f32, f32) {
    let (top, bottom) = visible;
    let screen = (bottom - top).max(0.0);
    let margin = screen * screens;
    ((top - margin).max(0.0), (bottom + margin).min(content_h.max(0.0)))
}

/// Whether tile `geom` intersects the CSS-pixel range `[top, bottom)`.
pub fn tile_intersects(geom: TileGeom, scale: f32, top_css: f32, bottom_css: f32) -> bool {
    let t0 = geom.y_px as f32;
    let t1 = (geom.y_px + geom.h_px) as f32;
    let r0 = top_css * scale;
    let r1 = bottom_css * scale;
    t0 < r1 && r0 < t1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_covers_document_exactly() {
        let total = total_px(1300.0, 1.0);
        assert_eq!(total, 1300);
        assert_eq!(tile_count(total), 3);
        let tiles: Vec<_> = (0..3).map(|i| tile_geom(i, total).unwrap()).collect();
        assert_eq!(tiles[0], TileGeom { index: 0, y_px: 0, h_px: 512 });
        assert_eq!(tiles[1], TileGeom { index: 1, y_px: 512, h_px: 512 });
        assert_eq!(tiles[2], TileGeom { index: 2, y_px: 1024, h_px: 276 });
        assert_eq!(tiles.iter().map(|t| t.h_px).sum::<u32>(), total);
        assert!(tile_geom(3, total).is_none());
    }

    #[test]
    fn hidpi_tiles_are_half_height_in_css() {
        let total = total_px(20_000.0, 2.0);
        assert_eq!(total, 40_000);
        let g = tile_geom(10, total).unwrap();
        assert_eq!(g.y_css(2.0), 2560.0);
        assert_eq!(g.h_css(2.0), 256.0);
        // No height cap: the last tile still exists for a 20k px document.
        assert!(tile_geom(tile_count(total) - 1, total).is_some());
    }

    #[test]
    fn range_to_tiles() {
        let total = total_px(5000.0, 1.0);
        assert_eq!(tiles_for_range(0.0, 512.0, 1.0, total), Some((0, 0)));
        assert_eq!(tiles_for_range(0.0, 513.0, 1.0, total), Some((0, 1)));
        assert_eq!(tiles_for_range(600.0, 1500.0, 1.0, total), Some((1, 2)));
        // Clamped to the document.
        assert_eq!(tiles_for_range(4900.0, 9000.0, 1.0, total), Some((9, 9)));
        assert_eq!(tiles_for_range(-200.0, 100.0, 1.0, total), Some((0, 0)));
        // Empty / outside.
        assert_eq!(tiles_for_range(100.0, 100.0, 1.0, total), None);
        assert_eq!(tiles_for_range(6000.0, 7000.0, 1.0, total), None);
        // Scale 2: 256 css px per tile.
        let total2 = total_px(5000.0, 2.0);
        assert_eq!(tiles_for_range(256.0, 600.0, 2.0, total2), Some((1, 2)));
    }

    #[test]
    fn expand_and_intersect() {
        assert_eq!(expand_range((1000.0, 1800.0), 1.0, 10_000.0), (200.0, 2600.0));
        assert_eq!(expand_range((100.0, 900.0), 1.0, 1200.0), (0.0, 1200.0));
        let g = tile_geom(1, 4096).unwrap();
        assert!(tile_intersects(g, 1.0, 1000.0, 1100.0));
        assert!(!tile_intersects(g, 1.0, 0.0, 512.0));
        assert!(!tile_intersects(g, 1.0, 1024.0, 2000.0));
        assert!(tile_intersects(g, 2.0, 300.0, 301.0));
    }

    #[test]
    fn layout_key_tracks_device_width() {
        assert_eq!(LayoutKey::new(800.0, 1.0, 1.0), LayoutKey::new(800.2, 1.0, 1.0));
        assert_ne!(LayoutKey::new(800.0, 1.0, 1.0), LayoutKey::new(801.0, 1.0, 1.0));
        assert_ne!(LayoutKey::new(800.0, 1.0, 1.0), LayoutKey::new(800.0, 2.0, 1.0));
        assert_ne!(LayoutKey::new(800.0, 1.0, 1.0), LayoutKey::new(800.0, 1.0, 1.2));
        assert_eq!(LayoutKey::new(1280.0, 1.5, 1.0).phys_w, 1920);
        assert_eq!(LayoutKey::new(1280.0, 1.5, 1.2).scale(), 1.5);
        assert_eq!(LayoutKey::new(1280.0, 1.5, 1.2).zoom(), 1.2);
        // Wide windows are no longer clamped to 2000 css px.
        assert_eq!(LayoutKey::new(3000.0, 1.0, 1.0).phys_w, 3000);
    }

    #[test]
    fn fit_applies_on_top_of_the_user_zoom() {
        let want = LayoutKey::new(360.0, 2.0, 1.5);
        assert_eq!(want.fit(), 1.0);
        assert_eq!(want.raster_w, want.phys_w);
        assert_eq!(want.requested(), want);
        // 360 / 640, rounded down: the layout is at least 640 css px wide.
        let fitted = LayoutKey::new(360.0, 2.0, 1.0).with_fit(360.0 / 640.0);
        assert_eq!(fitted.fit_milli, 562);
        assert!(fitted.layout_w() >= 640.0);
        let zoomed = want.with_fit(0.5).with_raster_w(1000);
        assert_eq!(zoomed.zoom(), 0.75);
        assert_eq!(zoomed.layout_w(), 480.0);
        assert_eq!(zoomed.raster_w_css(), 500.0);
        assert_ne!(zoomed, want);
        assert_eq!(zoomed.requested(), want);
        // Never narrower than the pane, never shrunk to nothing.
        assert_eq!(want.with_raster_w(10).raster_w, want.phys_w);
        assert_eq!(want.with_fit(0.0).fit_milli, 1);
    }
}
