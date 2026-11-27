use gpui::{Hsla, rgb, rgba};

pub const SPACE_4: f32 = 4.0;
pub const SPACE_8: f32 = 8.0;
pub const SPACE_12: f32 = 12.0;
pub const SPACE_16: f32 = 16.0;
pub const SPACE_20: f32 = 20.0;
pub const SPACE_24: f32 = 24.0;

pub const CONTROL_SM: f32 = 28.0;
pub const CONTROL_MD: f32 = 36.0;
pub const CONTROL_INPUT: f32 = 40.0;
pub const CONTROL_LG: f32 = 44.0;
pub const MARK: f32 = 8.0;
pub const BRACKET_LEN: f32 = 10.0;

pub const FONT_SANS: &str = "Geist";
pub const FONT_MONO: &str = "Geist Mono";
pub const FONT_BRAILLE: &str = "DejaVu Sans Mono";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FilamentTheme {
    pub mode: ThemeMode,
    pub bg: Hsla,
    pub surf: Hsla,
    pub surf2: Hsla,
    pub win_hover: Hsla,
    pub selection_bg: Hsla,
    pub line: Hsla,
    pub line2: Hsla,
    pub ink: Hsla,
    pub mute: Hsla,
    pub sig: Hsla,
    pub on_sig: Hsla,
    pub dot: Hsla,
    pub scrim: Hsla,
}

impl FilamentTheme {
    pub fn from_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::dark(),
            ThemeMode::Light => Self::light(),
        }
    }

    pub fn dark() -> Self {
        let ink: Hsla = rgb(0xecebe7).into();
        Self {
            mode: ThemeMode::Dark,
            bg: rgb(0x0a0a0b).into(),
            surf: rgb(0x111214).into(),
            surf2: rgb(0x16171a).into(),
            win_hover: rgb(0x282b31).into(),
            selection_bg: rgba(0xff5b3744).into(),
            line: rgb(0x24262a).into(),
            line2: rgb(0x62666e).into(),
            ink,
            mute: rgb(0x8d9096).into(),
            sig: rgb(0xff5b37).into(),
            on_sig: rgb(0x0a0a0b).into(),
            dot: ink,
            scrim: rgba(0x0a0a0bb8).into(),
        }
    }

    pub fn light() -> Self {
        let ink: Hsla = rgb(0x111111).into();
        Self {
            mode: ThemeMode::Light,
            bg: rgb(0xf3f2ee).into(),
            surf: rgb(0xfbfaf7).into(),
            surf2: rgb(0xeceae4).into(),
            win_hover: rgb(0xe2dfd7).into(),
            selection_bg: rgba(0xc2321133).into(),
            line: rgb(0xd6d4cc).into(),
            line2: rgb(0x85827a).into(),
            ink,
            mute: rgb(0x5c5a55).into(),
            sig: rgb(0xc23211).into(),
            on_sig: rgb(0xffffff).into(),
            dot: ink,
            scrim: rgba(0x11111152).into(),
        }
    }
}
