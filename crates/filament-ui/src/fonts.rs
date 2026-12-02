use std::borrow::Cow;

pub const GEIST_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Geist-Regular.ttf");
pub const GEIST_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/Geist-Medium.ttf");
pub const GEIST_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/Geist-SemiBold.ttf");
pub const GEIST_BOLD: &[u8] = include_bytes!("../../../assets/fonts/Geist-Bold.ttf");
pub const GEIST_ITALIC: &[u8] = include_bytes!("../../../assets/fonts/Geist-Italic.ttf");
pub const GEIST_BOLD_ITALIC: &[u8] = include_bytes!("../../../assets/fonts/Geist-BoldItalic.ttf");

pub const GEIST_MONO_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/GeistMono-Regular.ttf");
pub const GEIST_MONO_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/GeistMono-Medium.ttf");
pub const GEIST_MONO_SEMIBOLD: &[u8] =
    include_bytes!("../../../assets/fonts/GeistMono-SemiBold.ttf");
pub const GEIST_MONO_BOLD: &[u8] = include_bytes!("../../../assets/fonts/GeistMono-Bold.ttf");

/// All bundled Geist and Geist Mono font faces (SIL Open Font License 1.1).
pub const BUNDLED_FONTS: &[&[u8]] = &[
    GEIST_REGULAR,
    GEIST_MEDIUM,
    GEIST_SEMIBOLD,
    GEIST_BOLD,
    GEIST_ITALIC,
    GEIST_BOLD_ITALIC,
    GEIST_MONO_REGULAR,
    GEIST_MONO_MEDIUM,
    GEIST_MONO_SEMIBOLD,
    GEIST_MONO_BOLD,
];

/// Registers the bundled Geist and Geist Mono faces with GPUI's text system.
/// Call once at application startup before creating windows.
pub fn register_bundled_fonts(cx: &gpui::App) -> gpui::Result<()> {
    let fonts = BUNDLED_FONTS
        .iter()
        .map(|bytes| Cow::Borrowed(*bytes))
        .collect();
    cx.text_system().add_fonts(fonts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_are_valid_ttf_faces() {
        for (i, bytes) in BUNDLED_FONTS.iter().enumerate() {
            assert!(bytes.len() > 1024, "font {i} is unexpectedly small");
            // OpenType/TrueType sfnt header: 0x00010000 or "OTTO"
            let tag = &bytes[..4];
            assert!(
                tag == [0x00, 0x01, 0x00, 0x00] || tag == b"OTTO",
                "font {i} has unexpected header {tag:?}"
            );
        }
    }
}
