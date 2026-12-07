//! The settings panel's rows: what each control is, which ones a recipe
//! shows, and how the keyboard and sliders change a recipe through them.

use std::ops::RangeInclusive;
use wallpaper_core::{Background, BgParam, Fade, Foreground, Palette, Recipe, Rgb, Tone, limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    Preset,
    Foreground,
    FgX,
    FgY,
    FgZoom,
    FgWarmth,
    FgSeed,
    FgTurn,
    FgTilt,
    FgMirror,
    Background,
    BgTone,
    BgStrength,
    BgDensity,
    BgScale,
    BgMoment,
    BgSeed,
    BgFade,
    Palette,
    Ground,
    Ink,
    Accent,
    /// The colour mixer, open under one of Ground, Ink and Accent.
    MixHex,
    MixHue,
    MixSat,
    MixLight,
    DotSize,
    Grid,
    Size,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Presets,
    Foreground,
    Background,
    Palette,
    Dots,
    Output,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Self::Presets => "PRESETS",
            Self::Foreground => "FOREGROUND",
            Self::Background => "BACKGROUND",
            Self::Palette => "PALETTE",
            Self::Dots => "DOTS",
            Self::Output => "OUTPUT",
        }
    }
}

/// A slider: its range, its keyboard steps, and how its value reads.
pub struct SliderSpec {
    pub range: RangeInclusive<f32>,
    pub step: f32,
    pub coarse: f32,
    pub format: fn(f32) -> String,
}

fn signed(v: f32) -> String {
    format!("{v:+.2}")
}

fn times(v: f32) -> String {
    format!("{v:.2}×")
}

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

fn seconds(v: f32) -> String {
    format!("{v:.0} s")
}

fn whole(v: f32) -> String {
    format!("{v:.0}")
}

fn hue(v: f32) -> String {
    format!("{v:.0}°")
}

fn angle(v: f32) -> String {
    if v == 0.0 {
        "0°".to_string()
    } else {
        format!("{v:+.0}°")
    }
}

const SEED: RangeInclusive<f32> = 0.0..=999.0;

impl Control {
    pub fn section(self) -> Section {
        use Control::*;
        match self {
            Preset => Section::Presets,
            Foreground | FgX | FgY | FgZoom | FgWarmth | FgSeed | FgTurn | FgTilt | FgMirror => {
                Section::Foreground
            }
            Background | BgTone | BgStrength | BgDensity | BgScale | BgMoment | BgSeed | BgFade => {
                Section::Background
            }
            Palette | Ground | Ink | Accent | MixHex | MixHue | MixSat | MixLight => {
                Section::Palette
            }
            DotSize | Grid => Section::Dots,
            Size => Section::Output,
        }
    }

    pub fn label(self) -> &'static str {
        use Control::*;
        match self {
            Preset => "Preset",
            Foreground | Background => "Effect",
            FgX => "Across",
            FgY => "Down",
            FgZoom => "Zoom",
            FgWarmth => "Warmth",
            FgSeed | BgSeed => "Seed",
            FgTurn => "Turn",
            FgTilt => "Tilt",
            FgMirror => "Mirror",
            BgTone => "Colour",
            BgStrength => "Strength",
            BgDensity => "Density",
            BgScale => "Scale",
            BgMoment => "Moment",
            BgFade => "Fade",
            Palette => "Palette",
            Ground => "Ground",
            Ink => "Ink",
            Accent => "Accent",
            MixHex => "Hex",
            MixHue => "Hue",
            MixSat => "Saturation",
            MixLight => "Lightness",
            DotSize => "Size",
            Grid => "Grid",
            Size => "Size",
        }
    }

    pub fn slider(self) -> Option<SliderSpec> {
        use Control::*;
        let spec = |range, step, coarse, format| {
            Some(SliderSpec {
                range,
                step,
                coarse,
                format,
            })
        };
        match self {
            FgX | FgY => spec(limits::OFFSET, 0.01, 0.1, signed),
            FgZoom => spec(limits::ZOOM, 0.05, 0.25, times),
            FgTilt => spec(limits::TILT, 1.0, 15.0, angle),
            FgWarmth => spec(limits::WARMTH, 0.05, 0.25, percent),
            FgSeed | BgSeed => spec(SEED, 1.0, 10.0, whole),
            BgStrength => spec(limits::STRENGTH, 0.05, 0.2, percent),
            BgDensity => spec(limits::DENSITY, 0.05, 0.2, percent),
            BgScale => spec(limits::SCALE, 0.05, 0.5, times),
            BgMoment => spec(limits::MOMENT, 1.0, 10.0, seconds),
            DotSize => spec(limits::DOT_SIZE, 0.05, 0.5, times),
            Grid => spec(limits::GRID, 0.01, 0.05, percent),
            MixHue => spec(0.0..=360.0, 1.0, 15.0, hue),
            MixSat | MixLight => spec(0.0..=1.0, 0.01, 0.1, percent),
            _ => None,
        }
    }

    /// Ground, Ink or Accent: a colour of the palette.
    pub fn is_colour(self) -> bool {
        matches!(self, Control::Ground | Control::Ink | Control::Accent)
    }

    /// One of the colour mixer's rows, whose values are the mixer's.
    pub fn is_mix(self) -> bool {
        MIX.contains(&self)
    }

    /// The controls `recipe` shows, top to bottom: the settings of an effect
    /// that is off, or that an effect does not read, are left out. The
    /// mixer's rows follow the colour `mixing`, when it is open.
    pub fn visible(recipe: &Recipe, mixing: Option<Control>) -> Vec<Control> {
        use Control::*;
        let mut rows = vec![Preset, Control::Foreground];
        let fg = recipe.foreground.effect;
        if fg != wallpaper_core::Foreground::None {
            rows.extend([FgX, FgY, FgZoom, FgWarmth]);
            if fg.seeded() {
                rows.push(FgSeed);
            }
            rows.extend([FgTurn, FgTilt, FgMirror]);
        }
        rows.push(Control::Background);
        let bg = recipe.background.effect;
        if bg != wallpaper_core::Background::None {
            rows.push(BgTone);
            for param in bg.params() {
                rows.push(match param {
                    BgParam::Strength => BgStrength,
                    BgParam::Density => BgDensity,
                    BgParam::Scale => BgScale,
                    BgParam::Moment => BgMoment,
                    BgParam::Seed => BgSeed,
                });
            }
            rows.push(BgFade);
        }
        rows.push(Control::Palette);
        for colour in [Ground, Ink, Accent] {
            rows.push(colour);
            if mixing == Some(colour) {
                rows.extend(MIX);
            }
        }
        rows.extend([DotSize, Grid, Size]);
        rows
    }
}

/// The colour mixer's rows, top to bottom.
pub const MIX: [Control; 4] = [
    Control::MixHex,
    Control::MixHue,
    Control::MixSat,
    Control::MixLight,
];

pub fn slider_value(recipe: &Recipe, control: Control) -> f32 {
    let (f, b) = (&recipe.foreground, &recipe.background);
    match control {
        Control::FgX => f.x,
        Control::FgY => f.y,
        Control::FgZoom => f.zoom,
        Control::FgTilt => f.tilt,
        Control::FgWarmth => f.warmth,
        Control::FgSeed => f.seed as f32,
        Control::BgStrength => b.strength,
        Control::BgDensity => b.density,
        Control::BgScale => b.scale,
        Control::BgMoment => b.moment,
        Control::BgSeed => b.seed as f32,
        Control::DotSize => recipe.dots.size,
        Control::Grid => recipe.dots.grid,
        _ => 0.0,
    }
}

/// Sets a slider, rounded to its step and kept in its range.
pub fn set_slider(recipe: &mut Recipe, control: Control, value: f32) {
    let Some(spec) = control.slider() else {
        return;
    };
    let v = ((value / spec.step).round() * spec.step).clamp(*spec.range.start(), *spec.range.end());
    let (f, b) = (&mut recipe.foreground, &mut recipe.background);
    match control {
        Control::FgX => f.x = v,
        Control::FgY => f.y = v,
        Control::FgZoom => f.zoom = v,
        Control::FgTilt => f.tilt = v,
        Control::FgWarmth => f.warmth = v,
        Control::FgSeed => f.seed = v as u32,
        Control::BgStrength => b.strength = v,
        Control::BgDensity => b.density = v,
        Control::BgScale => b.scale = v,
        Control::BgMoment => b.moment = v,
        Control::BgSeed => b.seed = v as u32,
        Control::DotSize => recipe.dots.size = v,
        Control::Grid => recipe.dots.grid = v,
        _ => {}
    }
}

/// `items` stepped `delta` places on from `current`, wrapping round.
pub fn cycle<T: PartialEq + Copy>(items: &[T], current: T, delta: i32) -> T {
    let at = items.iter().position(|i| *i == current).unwrap_or(0) as i32;
    items[(at + delta).rem_euclid(items.len() as i32) as usize]
}

pub const TURNS: [u16; 4] = [0, 90, 180, 270];
pub const TONES: [Tone; 2] = [Tone::Ink, Tone::Accent];

pub fn tone_label(tone: Tone) -> &'static str {
    match tone {
        Tone::Ink => "Ink",
        Tone::Accent => "Accent",
    }
}

/// Each distinct colour the stock palettes use for one role, with the
/// palette it comes from.
pub fn stock_colors(role: Control) -> Vec<(String, Rgb)> {
    let mut out: Vec<(String, Rgb)> = Vec::new();
    for p in Palette::stock() {
        let c = match role {
            Control::Ground => p.ground,
            Control::Ink => p.ink,
            _ => p.accent,
        };
        if !out.iter().any(|(_, seen)| *seen == c) {
            out.push((p.name.clone(), c));
        }
    }
    out
}

/// The recipe's colour for `role` (Ground, Ink or Accent).
pub fn role_color(recipe: &Recipe, role: Control) -> Rgb {
    let p = &recipe.palette;
    match role {
        Control::Ground => p.ground,
        Control::Ink => p.ink,
        _ => p.accent,
    }
}

/// Steps a choice or toggle. Returns whether the recipe changed. Presets
/// and the output size are the app's, not the recipe's, and are stepped
/// there.
pub fn step_choice(recipe: &mut Recipe, control: Control, delta: i32) -> bool {
    let before = recipe.clone();
    match control {
        Control::Foreground => {
            recipe.foreground.effect = cycle(&Foreground::ALL, recipe.foreground.effect, delta);
            recipe.name = recipe.describe();
        }
        Control::Background => {
            recipe.background.effect = cycle(&Background::ALL, recipe.background.effect, delta);
            recipe.name = recipe.describe();
        }
        Control::FgTurn => {
            recipe.foreground.turn = cycle(&TURNS, recipe.foreground.turn, delta);
        }
        Control::FgMirror => recipe.foreground.mirror = !recipe.foreground.mirror,
        Control::BgTone => recipe.background.tone = cycle(&TONES, recipe.background.tone, delta),
        Control::BgFade => {
            recipe.background.fade = cycle(&Fade::ALL, recipe.background.fade, delta)
        }
        Control::Palette => {
            let stock = Palette::stock();
            let names: Vec<&str> = stock.iter().map(|p| p.name.as_str()).collect();
            let current = names
                .iter()
                .position(|n| *n == recipe.palette.name)
                .map(|i| names[i])
                .unwrap_or(if delta > 0 {
                    names[names.len() - 1]
                } else {
                    names[0]
                });
            let next = cycle(&names, current, delta);
            recipe.palette = Palette::stock_named(next).unwrap_or_default();
        }
        Control::Ground | Control::Ink | Control::Accent => {
            let colors: Vec<Rgb> = stock_colors(control).into_iter().map(|(_, c)| c).collect();
            let current = role_color(recipe, control);
            let next = if colors.contains(&current) {
                cycle(&colors, current, delta)
            } else {
                colors[0]
            };
            set_role_color(recipe, control, next);
        }
        _ => {}
    }
    *recipe != before
}

/// Sets one colour of the palette, which then is a mix of its own unless it
/// matches a stock palette again.
pub fn set_role_color(recipe: &mut Recipe, role: Control, color: Rgb) {
    let p = &mut recipe.palette;
    match role {
        Control::Ground => p.ground = color,
        Control::Ink => p.ink = color,
        _ => p.accent = color,
    }
    p.rename();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_visible_row_reads_its_own_settings() {
        for recipe in Recipe::presets() {
            let rows = Control::visible(&recipe, None);
            assert_eq!(rows[0], Control::Preset);
            assert_eq!(*rows.last().unwrap(), Control::Size);
            let fg = recipe.foreground.effect;
            assert_eq!(
                rows.contains(&Control::FgSeed),
                fg.seeded(),
                "{}",
                recipe.name
            );
            if recipe.background.effect == Background::None {
                assert!(!rows.contains(&Control::BgTone));
            }
            assert!(!rows.iter().any(|c| c.is_mix()));
        }
    }

    #[test]
    fn the_mixer_opens_under_its_colour() {
        let recipe = Recipe::default();
        for colour in [Control::Ground, Control::Ink, Control::Accent] {
            let rows = Control::visible(&recipe, Some(colour));
            let at = rows.iter().position(|c| *c == colour).unwrap();
            assert_eq!(rows[at + 1..at + 1 + MIX.len()], MIX);
            assert_eq!(rows.iter().filter(|c| c.is_mix()).count(), MIX.len());
            for c in MIX {
                assert_eq!(c.section(), Section::Palette);
            }
        }
    }

    #[test]
    fn sliders_round_and_clamp() {
        let mut r = Recipe::default();
        set_slider(&mut r, Control::FgZoom, 1.234);
        assert!((r.foreground.zoom - 1.25).abs() < 1e-5);
        set_slider(&mut r, Control::FgZoom, 99.0);
        assert_eq!(r.foreground.zoom, *limits::ZOOM.end());
        set_slider(&mut r, Control::FgSeed, 41.6);
        assert_eq!(r.foreground.seed, 42);
        assert_eq!(slider_value(&r, Control::FgSeed), 42.0);
        for c in [Control::BgMoment, Control::Grid, Control::DotSize] {
            set_slider(&mut r, c, -5.0);
            assert_eq!(slider_value(&r, c), *c.slider().unwrap().range.start());
        }
    }

    #[test]
    fn choices_cycle_and_wrap() {
        let mut r = Recipe::default();
        assert!(step_choice(&mut r, Control::FgTurn, -1));
        assert_eq!(r.foreground.turn, 270);
        assert!(step_choice(&mut r, Control::Foreground, 1));
        assert_ne!(r.foreground.effect, Recipe::default().foreground.effect);
        assert_eq!(r.name, r.describe());
        // Every palette is reached and the cycle comes back round.
        let n = Palette::stock().len();
        let start = r.palette.clone();
        for _ in 0..n {
            assert!(step_choice(&mut r, Control::Palette, 1));
        }
        assert_eq!(r.palette, start);
    }

    #[test]
    fn mixing_one_colour_names_the_palette_only_when_it_matches() {
        let mut r = Recipe::default();
        let glacier = Palette::stock_named("Glacier").unwrap();
        set_role_color(&mut r, Control::Accent, glacier.accent);
        assert_eq!(r.palette.name, "");
        set_role_color(&mut r, Control::Accent, Palette::default().accent);
        assert_eq!(r.palette.name, "Filament");
        assert!(step_choice(&mut r, Control::Accent, 1));
        assert_ne!(r.palette.accent, Palette::default().accent);
    }
}
