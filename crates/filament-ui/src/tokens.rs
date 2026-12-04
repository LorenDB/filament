use gpui::{FontWeight, Hsla, Pixels, Rgba, WindowAppearance, px, rgb, rgba};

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
/// The smallest a control is in a touch layout ([`FilamentTheme::touch`]): a
/// fingertip's width. Its drawing may be smaller inside that box.
pub const TOUCH_TARGET: f32 = CONTROL_LG;
pub const MARK: f32 = 8.0;
pub const BRACKET_LEN: f32 = 10.0;

pub const DEFAULT_ZOOM_PERCENT: u16 = 100;
pub const MIN_ZOOM_PERCENT: u16 = 80;
pub const MAX_ZOOM_PERCENT: u16 = 150;
pub const ZOOM_STEP_PERCENT: u16 = 10;

pub const FONT_SANS: &str = "Geist";
pub const FONT_MONO: &str = "Geist Mono";

/// The smallest text in the system, in px at 100% text size: the spec's
/// `fl-value`. [`FilamentTheme::sz`] never sets text smaller than this times the
/// text-size setting.
pub const TEXT_MIN: f32 = 13.0;
/// [`TextStep::Display`] in a phone layout (the spec's clamp below 600px wide).
pub const DISPLAY_PHONE: f32 = 32.0;

/// The design system's type styles (`fl-display` … `fl-glyph`). Four sizes do
/// almost all the work (display, title, body and value), with `ui` for the
/// labels of controls. Size text with [`FilamentTheme::text`], which follows the
/// text-size setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStep {
    /// 48px semibold page titles, one per view ([`DISPLAY_PHONE`] on phones).
    Display,
    /// 28px semibold section headings.
    Title,
    /// 16px paragraphs and text fields.
    Body,
    /// 14px medium labels of buttons, tabs, list items and panel headings.
    Ui,
    /// 13px Geist Mono values: keys, timestamps, paths, counts. The smallest size.
    Value,
    /// 16px Braille text (spinners, progress bars, sparklines).
    Glyph,
}

impl TextStep {
    pub const ALL: [Self; 6] = [
        Self::Display,
        Self::Title,
        Self::Body,
        Self::Ui,
        Self::Value,
        Self::Glyph,
    ];

    /// The spec's name for the style.
    pub fn name(self) -> &'static str {
        match self {
            Self::Display => "fl-display",
            Self::Title => "fl-title",
            Self::Body => "fl-body",
            Self::Ui => "fl-ui",
            Self::Value => "fl-value",
            Self::Glyph => "fl-glyph",
        }
    }

    /// Font size in px at 100% text size.
    pub fn size(self) -> f32 {
        match self {
            Self::Display => 48.0,
            Self::Title => 28.0,
            Self::Body | Self::Glyph => 16.0,
            Self::Ui => 14.0,
            Self::Value => TEXT_MIN,
        }
    }

    /// Line height as a multiple of the size.
    pub fn leading(self) -> f32 {
        match self {
            Self::Display => 1.05,
            Self::Title => 1.1,
            Self::Body => 1.55,
            Self::Ui | Self::Value => 1.4,
            Self::Glyph => 1.0,
        }
    }

    pub fn weight(self) -> FontWeight {
        match self {
            Self::Display | Self::Title => FontWeight::SEMIBOLD,
            Self::Ui => FontWeight::MEDIUM,
            Self::Body | Self::Value | Self::Glyph => FontWeight::NORMAL,
        }
    }

    /// Whether the style is set in [`FONT_MONO`].
    pub fn mono(self) -> bool {
        self == Self::Value
    }
}

pub fn clamp_zoom_percent(zoom: u16) -> u16 {
    if zoom == 0 {
        DEFAULT_ZOOM_PERCENT
    } else {
        zoom.clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT)
    }
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn from_config_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("light") {
            Self::Light
        } else if s.eq_ignore_ascii_case("dark") {
            Self::Dark
        } else {
            Self::System
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn resolve(self, system: WindowAppearance) -> ThemeMode {
        match self {
            Self::System => match system {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
                WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
            },
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FilamentTheme {
    pub mode: ThemeMode,
    pub scale: f32,
    /// A layout used with fingers (a phone, or any Android screen): controls sized
    /// with [`FilamentTheme::target`] grow to [`TOUCH_TARGET`], and menus leave out
    /// keyboard shortcuts. Off by default; an app turns it on with
    /// [`FilamentTheme::with_touch`].
    pub touch: bool,
    pub bg: Hsla,
    pub surf: Hsla,
    /// Soft elevated fill for chips, badges, active menus, and secondary surfaces.
    pub surf2: Hsla,
    /// Selected rows in the thread list and folder rail: light orange tint.
    pub selected: Hsla,
    /// Pointer-hover fill for rows, buttons and window controls: neutral and fainter
    /// than `selected`. `mute` and `ink` text stay at or above 4.5:1 on it.
    pub hover: Hsla,
    /// Fill of a row, button or menu item while it is pressed: a step past
    /// `hover`, still neutral, with text at or above 4.5:1 on it.
    pub pressed: Hsla,
    pub selection_bg: Hsla,
    /// Decorative rules, panel and dialog edges and structural dividers: faint
    /// (about 1.3:1), only where text, spacing or a `line2` edge also marks the
    /// boundary.
    pub line: Hsla,
    /// Edges of anything a person operates (buttons, text fields, toggles), resting
    /// crop marks and scrollbar thumbs: 3:1 or better against `bg` and `surf`.
    /// Emphasis steps up to `ink` (a hovered button, a focused field's edge); keyboard
    /// focus is a separate `sig` ring outside the edge.
    pub line2: Hsla,
    pub ink: Hsla,
    pub mute: Hsla,
    /// Primary accent (orange): Compose, primary CTAs, focus, selection bar.
    pub sig: Hsla,
    pub on_sig: Hsla,
    /// Destructive & error red: distinct from `sig`. Used for Delete hover, errors,
    /// and destructive confirmations.
    pub danger: Hsla,
    /// Solid fill for destructive confirmation buttons (white text).
    pub danger_fill: Hsla,
    pub on_danger: Hsla,
    /// Warm amber for flagged indicators and re-auth notices.
    pub warn: Hsla,
    pub account_palette: [Hsla; 6],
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

    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = scale.clamp(0.5, 2.0);
        self
    }

    /// Turns the touch layout on or off (see [`FilamentTheme::touch`]).
    pub fn with_touch(mut self, touch: bool) -> Self {
        self.touch = touch;
        self
    }

    /// The scaled size of a control that is `size` px in a pointer layout: at
    /// least [`TOUCH_TARGET`] in a touch layout, so a finger can hit it.
    pub fn target(&self, size: f32) -> Pixels {
        self.sp(touch_target(size, self.touch))
    }

    pub fn sf(&self, size: f32) -> f32 {
        size * self.scale
    }

    /// Scaled length snapped to whole logical pixels for crisp control heights and borders.
    pub fn sp(&self, size: f32) -> Pixels {
        px((size * self.scale).round())
    }

    /// Scaled font size or line height, never under [`TEXT_MIN`] before scaling:
    /// at 100% text size and above, no text is smaller than 13px. The floor
    /// scales with the text-size setting like every other size, the way a
    /// browser's zoom scales the spec's CSS pixels, so a person who chooses 80%
    /// gets 13 × 0.8 = 10.4px. Use [`FilamentTheme::sf`] or [`FilamentTheme::sp`]
    /// for anything that is not text.
    pub fn sz(&self, size: f32) -> Pixels {
        px(size.max(TEXT_MIN) * self.scale)
    }

    /// The scaled font size of a type style.
    pub fn text(&self, step: TextStep) -> Pixels {
        self.sz(step.size())
    }

    /// The scaled line height of a type style.
    pub fn text_leading(&self, step: TextStep) -> Pixels {
        self.sz(step.size() * step.leading())
    }

    pub fn account_color(&self, index: usize) -> Hsla {
        self.account_palette[index % self.account_palette.len()]
    }

    pub fn dark() -> Self {
        let ink: Hsla = rgb(0xecebe7).into();
        Self {
            mode: ThemeMode::Dark,
            scale: 1.0,
            touch: false,
            bg: rgb(0x0a0a0b).into(),
            surf: rgb(0x111214).into(),
            surf2: rgb(0x1c1e22).into(),
            selected: rgba(0xff5b3728).into(),
            hover: rgba(0xffffff0b).into(),
            pressed: rgba(0xffffff14).into(),
            selection_bg: rgba(0xff5b3744).into(),
            line: rgb(0x24262a).into(),
            line2: rgb(0x62666e).into(),
            ink,
            mute: rgb(0x8d9096).into(),
            sig: rgb(0xff5b37).into(),
            on_sig: rgb(0x0a0a0b).into(),
            danger: rgb(0xf56568).into(),
            danger_fill: rgb(0xc82d32).into(),
            on_danger: rgb(0xffffff).into(),
            warn: rgb(0xf0a830).into(),
            account_palette: [
                rgb(0x5b9cf6).into(),
                rgb(0x34d399).into(),
                rgb(0xa78bfa).into(),
                rgb(0x22d3ee).into(),
                rgb(0xf472b6).into(),
                rgb(0x818cf8).into(),
            ],
            dot: ink,
            scrim: rgba(0x0a0a0bb8).into(),
        }
    }

    pub fn light() -> Self {
        let ink: Hsla = rgb(0x111111).into();
        Self {
            mode: ThemeMode::Light,
            scale: 1.0,
            touch: false,
            bg: rgb(0xf3f2ee).into(),
            surf: rgb(0xfbfaf7).into(),
            surf2: rgb(0xebe9e2).into(),
            selected: rgba(0xc232111a).into(),
            hover: rgba(0x1111110e).into(),
            pressed: rgba(0x11111116).into(),
            selection_bg: rgba(0xc2321133).into(),
            line: rgb(0xd6d4cc).into(),
            line2: rgb(0x85827a).into(),
            ink,
            mute: rgb(0x5c5a55).into(),
            sig: rgb(0xc23211).into(),
            on_sig: rgb(0xffffff).into(),
            danger: rgb(0xb91c1c).into(),
            danger_fill: rgb(0xb91c1c).into(),
            on_danger: rgb(0xffffff).into(),
            warn: rgb(0x945204).into(),
            account_palette: [
                rgb(0x2563eb).into(),
                rgb(0x059669).into(),
                rgb(0x7c3aed).into(),
                rgb(0x0891b2).into(),
                rgb(0xdb2777).into(),
                rgb(0x4f46e5).into(),
            ],
            dot: ink,
            scrim: rgba(0x11111152).into(),
        }
    }
}

/// A control's size before zoom: `size`, or [`TOUCH_TARGET`] if that is larger
/// and the layout is for touch.
pub fn touch_target(size: f32, touch: bool) -> f32 {
    if touch { size.max(TOUCH_TARGET) } else { size }
}

pub fn over(fg: Hsla, bg: Hsla) -> Hsla {
    let fg: Rgba = fg.into();
    let bg: Rgba = bg.into();
    let a = fg.a;
    Rgba {
        r: fg.r * a + bg.r * (1.0 - a),
        g: fg.g * a + bg.g * (1.0 - a),
        b: fg.b * a + bg.b * (1.0 - a),
        a: 1.0,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Hsla) -> f32 {
        let c: Rgba = c.into();
        let lin = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn text_stays_aa_on_every_row_fill() {
        for theme in [FilamentTheme::dark(), FilamentTheme::light()] {
            let fills = [
                ("bg", theme.bg),
                ("surf", theme.surf),
                ("surf2", theme.surf2),
                ("hover_on_bg", over(theme.hover, theme.bg)),
                ("hover_on_surf", over(theme.hover, theme.surf)),
                ("pressed_on_bg", over(theme.pressed, theme.bg)),
                ("pressed_on_surf", over(theme.pressed, theme.surf)),
                ("selected_on_bg", over(theme.selected, theme.bg)),
                ("selected_on_surf", over(theme.selected, theme.surf)),
            ];
            for (name, fill) in fills {
                for (text, color) in [
                    ("ink", theme.ink),
                    ("mute", theme.mute),
                    ("danger", theme.danger),
                    ("warn", theme.warn),
                ] {
                    let ratio = contrast(color, fill);
                    assert!(
                        ratio >= 4.5,
                        "{text} on {name} is {ratio:.2}:1 in {:?}",
                        theme.mode
                    );
                }
            }
            assert!(contrast(theme.on_sig, theme.sig) >= 4.5, "{:?}", theme.mode);
            assert!(
                contrast(theme.on_danger, theme.danger_fill) >= 4.5,
                "{:?}",
                theme.mode
            );
        }
    }

    #[test]
    fn control_edges_and_the_focus_ring_stand_out_from_their_ground() {
        for theme in [FilamentTheme::dark(), FilamentTheme::light()] {
            // WCAG 1.4.11: a control's boundary needs 3:1 against what it sits on.
            for (name, ground) in [("bg", theme.bg), ("surf", theme.surf)] {
                let ratio = contrast(theme.line2, ground);
                assert!(
                    ratio >= 3.0,
                    "line2 on {name} is {ratio:.2}:1 in {:?}",
                    theme.mode
                );
                // `line` is the faint decorative rule, not a control edge.
                assert!(contrast(theme.line, ground) < 2.0, "{:?}", theme.mode);
            }
            for (name, ground) in [
                ("bg", theme.bg),
                ("surf", theme.surf),
                ("surf2", theme.surf2),
                ("hover_on_surf", over(theme.hover, theme.surf)),
                ("selected_on_bg", over(theme.selected, theme.bg)),
            ] {
                let ratio = contrast(theme.sig, ground);
                assert!(
                    ratio >= 3.0,
                    "the sig focus ring on {name} is {ratio:.2}:1 in {:?}",
                    theme.mode
                );
            }
        }
    }

    #[test]
    fn selected_stands_out_above_faint_neutral_hover() {
        for theme in [FilamentTheme::dark(), FilamentTheme::light()] {
            for (ground_name, ground) in [("bg", theme.bg), ("surf", theme.surf)] {
                let hover_fill = over(theme.hover, ground);
                let selected_fill = over(theme.selected, ground);
                assert!(
                    contrast(hover_fill, ground) > 1.05,
                    "hover too faint on {ground_name} in {:?}",
                    theme.mode
                );
                assert!(
                    contrast(selected_fill, ground) > contrast(hover_fill, ground),
                    "selected should stand out more than hover on {ground_name} in {:?}",
                    theme.mode
                );
            }
        }
    }

    #[test]
    fn pressed_stands_out_above_hover() {
        for theme in [FilamentTheme::dark(), FilamentTheme::light()] {
            for ground in [theme.bg, theme.surf] {
                let hover_fill = over(theme.hover, ground);
                let pressed_fill = over(theme.pressed, ground);
                assert!(
                    contrast(pressed_fill, ground) > contrast(hover_fill, ground) * 1.04,
                    "pressed should read as a step past hover in {:?}",
                    theme.mode
                );
            }
        }
    }

    #[test]
    fn touch_layouts_grow_small_controls_to_a_fingertip() {
        assert_eq!(touch_target(32.0, false), 32.0);
        assert_eq!(touch_target(22.0, false), 22.0);
        assert_eq!(touch_target(32.0, true), TOUCH_TARGET);
        assert_eq!(touch_target(56.0, true), 56.0);

        let desk = FilamentTheme::dark().with_scale(1.25);
        assert_eq!(desk.target(32.0), px(40.0));
        let touch = desk.with_touch(true);
        assert!(touch.touch);
        assert_eq!(touch.target(32.0), px(55.0));
        assert_eq!(
            FilamentTheme::light().with_touch(true).target(24.0),
            px(44.0)
        );
        // Off unless asked for, so other apps keep their sizes.
        assert!(!FilamentTheme::from_mode(ThemeMode::Light).touch);
    }

    #[test]
    fn type_steps_match_the_spec_at_100_percent() {
        let theme = FilamentTheme::dark();
        let (semibold, medium, normal) =
            (FontWeight::SEMIBOLD, FontWeight::MEDIUM, FontWeight::NORMAL);
        // tokens.css: `--text-fl-*`.
        let spec = [
            (TextStep::Display, "fl-display", 48.0, 1.05, semibold),
            (TextStep::Title, "fl-title", 28.0, 1.1, semibold),
            (TextStep::Body, "fl-body", 16.0, 1.55, normal),
            (TextStep::Ui, "fl-ui", 14.0, 1.4, medium),
            (TextStep::Value, "fl-value", 13.0, 1.4, normal),
            (TextStep::Glyph, "fl-glyph", 16.0, 1.0, normal),
        ];
        assert_eq!(spec.len(), TextStep::ALL.len());
        for (step, name, size, leading, weight) in spec {
            assert_eq!(step.name(), name);
            assert_eq!(theme.text(step), px(size), "{name}");
            assert_eq!(theme.text_leading(step), px(size * leading), "{name}");
            assert_eq!(step.weight(), weight, "{name}");
            assert_eq!(step.mono(), step == TextStep::Value, "{name}");
        }
        // The value style is the smallest, and it is the floor.
        let smallest = TextStep::ALL
            .map(TextStep::size)
            .into_iter()
            .fold(f32::MAX, f32::min);
        assert_eq!(smallest, TEXT_MIN);
    }

    #[test]
    fn type_steps_follow_the_text_size_setting() {
        for percent in [
            MIN_ZOOM_PERCENT,
            90,
            DEFAULT_ZOOM_PERCENT,
            125,
            MAX_ZOOM_PERCENT,
        ] {
            let scale = f32::from(percent) / 100.0;
            let theme = FilamentTheme::light().with_scale(scale);
            for step in TextStep::ALL {
                assert_eq!(
                    theme.text(step),
                    px(step.size() * scale),
                    "{step:?} at {percent}%"
                );
            }
        }
    }

    #[test]
    fn no_text_is_set_under_the_floor() {
        // At 100% and above nothing is under 13px, whatever size a caller asks for.
        for scale in [1.0, 1.1, 1.25, 1.5] {
            let theme = FilamentTheme::dark().with_scale(scale);
            for asked in [0.0, 9.0, 10.5, 11.0, 11.5, 12.0, 12.5] {
                assert!(theme.sz(asked) >= px(TEXT_MIN), "{asked} at {scale}");
                assert_eq!(theme.sz(asked), px(TEXT_MIN * scale), "{asked} at {scale}");
            }
            // Sizes above the floor scale as they always did.
            assert_eq!(theme.sz(14.0), px(14.0 * scale));
            assert_eq!(theme.sz(20.0), px(20.0 * scale));
        }
        // Text the person shrinks (80%) shrinks with everything else: the floor
        // is the spec's 13px, which scale like a browser's CSS pixels.
        let small = FilamentTheme::dark().with_scale(0.8);
        assert_eq!(small.sz(11.0), px(TEXT_MIN * 0.8));
        assert_eq!(small.sz(16.0), px(16.0 * 0.8));
        // Lengths that are not text are not floored.
        assert_eq!(FilamentTheme::dark().sf(7.0), 7.0);
        assert_eq!(FilamentTheme::dark().sp(9.0), px(9.0));
    }

    #[test]
    fn theme_preference_parses_and_resolves_system() {
        assert_eq!(
            ThemePreference::from_config_str(""),
            ThemePreference::System
        );
        assert_eq!(
            ThemePreference::from_config_str("system"),
            ThemePreference::System
        );
        assert_eq!(
            ThemePreference::from_config_str("Light"),
            ThemePreference::Light
        );
        assert_eq!(
            ThemePreference::from_config_str("DARK"),
            ThemePreference::Dark
        );

        assert_eq!(
            ThemePreference::System.resolve(WindowAppearance::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            ThemePreference::System.resolve(WindowAppearance::Light),
            ThemeMode::Light
        );
        assert_eq!(
            ThemePreference::Light.resolve(WindowAppearance::Dark),
            ThemeMode::Light
        );
        assert_eq!(
            ThemePreference::Dark.resolve(WindowAppearance::Light),
            ThemeMode::Dark
        );
    }
}
