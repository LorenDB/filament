//! Paper sizes and margins.

/// CSS pixels per millimeter (96 px per inch).
pub(crate) const PX_PER_MM: f32 = 96.0 / 25.4;
/// PDF points per CSS pixel (72 pt and 96 px per inch).
pub(crate) const PT_PER_PX: f32 = 72.0 / 96.0;
/// PDF points per millimeter.
pub(crate) const PT_PER_MM: f32 = 72.0 / 25.4;

/// The margin used when the caller asks for none: wide enough to read
/// comfortably and to stay clear of every printer's unprintable edge.
pub const DEFAULT_MARGIN_MM: f32 = 15.0;

/// A sheet of paper, as it is printed (landscape sheets are wider than tall),
/// with the margins around the printed area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSetup {
    pub width_mm: f32,
    pub height_mm: f32,
    pub margin_top_mm: f32,
    pub margin_right_mm: f32,
    pub margin_bottom_mm: f32,
    pub margin_left_mm: f32,
}

impl PageSetup {
    /// ISO A4, 210 × 297 mm.
    pub const A4: Self = Self::with_size(210.0, 297.0);
    /// US Letter, 8.5 × 11 in.
    pub const LETTER: Self = Self::with_size(215.9, 279.4);

    /// A sheet of the given size with [`DEFAULT_MARGIN_MM`] on every side.
    pub const fn with_size(width_mm: f32, height_mm: f32) -> Self {
        Self {
            width_mm,
            height_mm,
            margin_top_mm: DEFAULT_MARGIN_MM,
            margin_right_mm: DEFAULT_MARGIN_MM,
            margin_bottom_mm: DEFAULT_MARGIN_MM,
            margin_left_mm: DEFAULT_MARGIN_MM,
        }
    }

    /// The same sheet with `mm` on every side.
    pub fn with_margins(mut self, mm: f32) -> Self {
        self.margin_top_mm = mm;
        self.margin_right_mm = mm;
        self.margin_bottom_mm = mm;
        self.margin_left_mm = mm;
        self
    }

    /// The paper people use where the user lives: Letter in the Americas
    /// countries that use it, A4 everywhere else. Read from the `LC_PAPER`
    /// locale (falling back to `LC_ALL` and `LANG` as the C library does).
    pub fn for_locale() -> Self {
        let locale = ["LC_ALL", "LC_PAPER", "LANG"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty())
            .unwrap_or_default();
        if uses_letter(&locale) {
            Self::LETTER
        } else {
            Self::A4
        }
    }

    /// Width of the printed area in CSS pixels.
    pub(crate) fn content_width_px(&self) -> f32 {
        ((self.width_mm - self.margin_left_mm - self.margin_right_mm) * PX_PER_MM).max(48.0)
    }

    /// Height of the printed area in CSS pixels.
    pub(crate) fn content_height_px(&self) -> f32 {
        ((self.height_mm - self.margin_top_mm - self.margin_bottom_mm) * PX_PER_MM).max(48.0)
    }

    /// Keeps the margins inside the sheet, leaving at least a quarter of it
    /// printable, and the sheet itself at least 50 mm on a side.
    pub(crate) fn sanitized(mut self) -> Self {
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        self.width_mm = finite(self.width_mm, 210.0).max(50.0);
        self.height_mm = finite(self.height_mm, 297.0).max(50.0);
        let max_x = self.width_mm * 0.375;
        let max_y = self.height_mm * 0.375;
        self.margin_left_mm = finite(self.margin_left_mm, 0.0).clamp(0.0, max_x);
        self.margin_right_mm = finite(self.margin_right_mm, 0.0).clamp(0.0, max_x);
        self.margin_top_mm = finite(self.margin_top_mm, 0.0).clamp(0.0, max_y);
        self.margin_bottom_mm = finite(self.margin_bottom_mm, 0.0).clamp(0.0, max_y);
        self
    }
}

impl Default for PageSetup {
    fn default() -> Self {
        Self::for_locale()
    }
}

/// Whether a locale name such as `en_US.UTF-8` or `es_MX` belongs to a
/// country that prints on Letter.
fn uses_letter(locale: &str) -> bool {
    const LETTER: &[&str] = &[
        "US", "CA", "MX", "CL", "CO", "CR", "DO", "GT", "PA", "PH", "PR", "SV", "VE",
    ];
    let name = locale.split(['.', '@']).next().unwrap_or("");
    name.split_once('_')
        .is_some_and(|(_, territory)| LETTER.contains(&territory))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letter_territories() {
        assert!(uses_letter("en_US.UTF-8"));
        assert!(uses_letter("es_MX"));
        assert!(uses_letter("fr_CA.utf8@euro"));
        assert!(!uses_letter("en_GB.UTF-8"));
        assert!(!uses_letter("de_DE"));
        assert!(!uses_letter("C"));
        assert!(!uses_letter(""));
    }

    #[test]
    fn content_area_leaves_out_the_margins() {
        let a4 = PageSetup::A4;
        assert!((a4.content_width_px() - 180.0 * PX_PER_MM).abs() < 0.01);
        assert!((a4.content_height_px() - 267.0 * PX_PER_MM).abs() < 0.01);
    }

    #[test]
    fn sanitizing_keeps_a_printable_area() {
        let odd = PageSetup {
            width_mm: f32::NAN,
            height_mm: 10.0,
            margin_top_mm: 500.0,
            margin_right_mm: -3.0,
            margin_bottom_mm: f32::INFINITY,
            margin_left_mm: 20.0,
        }
        .sanitized();
        assert_eq!(odd.width_mm, 210.0);
        assert_eq!(odd.height_mm, 50.0);
        assert_eq!(odd.margin_right_mm, 0.0);
        assert!(odd.content_height_px() > 0.0);
        assert!(odd.margin_top_mm + odd.margin_bottom_mm < odd.height_mm);
    }
}
