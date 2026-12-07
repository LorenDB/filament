//! A recipe is everything that makes a wallpaper, apart from its size: a
//! foreground, a background, a palette and the dots. Recipes are saved as
//! TOML, and the presets are recipes.

use crate::background::{Background, BackgroundSpec, Fade, Tone};
use crate::field::{ALPHA_UNLIT, Rng};
use crate::foreground::{Foreground, ForegroundSpec};
use crate::palette::Palette;
use anyhow::Context;
use serde::{Deserialize, Serialize, Serializer};
use std::ops::RangeInclusive;
use std::path::Path;

/// The range each setting is kept in, for loading recipes and for the
/// app's sliders.
pub mod limits {
    use std::ops::RangeInclusive;

    pub const OFFSET: RangeInclusive<f32> = -0.6..=0.6;
    pub const ZOOM: RangeInclusive<f32> = 0.4..=2.5;
    pub const TILT: RangeInclusive<f32> = -180.0..=180.0;
    pub const WARMTH: RangeInclusive<f32> = 0.0..=2.0;
    pub const STRENGTH: RangeInclusive<f32> = 0.0..=1.6;
    pub const DENSITY: RangeInclusive<f32> = 0.0..=1.0;
    pub const SCALE: RangeInclusive<f32> = 0.4..=4.0;
    pub const MOMENT: RangeInclusive<f32> = 0.0..=120.0;
    pub const DOT_SIZE: RangeInclusive<f32> = 0.5..=4.0;
    pub const GRID: RangeInclusive<f32> = 0.0..=0.3;
}

/// Writes an `f32` as its shortest decimal (`1.9`, not the
/// `1.899999976158142` its widening to `f64` would give), so saved recipes
/// stay readable.
pub(crate) fn tidy<S: Serializer>(v: &f32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64(v.to_string().parse().unwrap_or(*v as f64))
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DotSpec {
    /// Dot size and spacing, relative to the field's (2px dots at 1080px).
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub size: f32,
    /// Opacity of the unlit dots; 0 hides the resting grid.
    #[serde(serialize_with = "crate::recipe::tidy")]
    pub grid: f32,
}

impl Default for DotSpec {
    fn default() -> Self {
        Self {
            size: 1.0,
            grid: ALPHA_UNLIT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recipe {
    pub name: String,
    pub foreground: ForegroundSpec,
    pub background: BackgroundSpec,
    pub palette: Palette,
    pub dots: DotSpec,
}

impl Default for Recipe {
    fn default() -> Self {
        Self::presets().remove(0)
    }
}

fn clamp(v: &mut f32, range: RangeInclusive<f32>, fallback: f32) {
    *v = if v.is_finite() {
        v.clamp(*range.start(), *range.end())
    } else {
        fallback
    };
}

/// A preset: a name and what it changes from the defaults.
fn preset(
    name: &str,
    fg: Foreground,
    bg: Background,
    tweak: impl FnOnce(&mut ForegroundSpec, &mut BackgroundSpec),
) -> Recipe {
    let mut foreground = ForegroundSpec {
        effect: fg,
        ..Default::default()
    };
    let mut background = BackgroundSpec {
        effect: bg,
        ..Default::default()
    };
    tweak(&mut foreground, &mut background);
    Recipe {
        name: name.to_string(),
        foreground,
        background,
        palette: Palette::stock()[0].clone(),
        dots: DotSpec::default(),
    }
}

/// `recipe` in the stock palette `name`.
fn in_palette(name: &str, mut recipe: Recipe) -> Recipe {
    if let Some(palette) = Palette::stock_named(name) {
        recipe.palette = palette;
    }
    recipe
}

impl Recipe {
    /// The stock wallpapers: the nine scenes Filament's wallpapers began
    /// with, then pairings of the newer effects.
    pub fn presets() -> Vec<Recipe> {
        use Background as B;
        use Foreground as F;
        vec![
            preset("Horizon", F::Horizon, B::Stars, |_, b| b.moment = 77.0),
            preset("Twist", F::Twist, B::Drift, |_, b| {
                b.moment = 27.0;
                b.scale = 1.8;
            }),
            preset("Helix", F::Helix, B::Drift, |_, b| {
                b.scale = 1.8;
                b.strength = 0.8;
            }),
            preset("Filament", F::Filament, B::Drift, |_, b| {
                b.scale = 1.5;
                b.strength = 0.8;
            }),
            preset("Ripple", F::Ripple, B::None, |_, _| {}),
            preset("Splash", F::Splash, B::None, |_, _| {}),
            preset("Threads", F::Threads, B::Stars, |f, b| {
                f.seed = 7;
                b.density = 0.25;
                b.moment = 77.0;
            }),
            preset("Ribbon", F::Ribbon, B::Stars, |_, b| {
                b.density = 0.25;
                b.moment = 77.0;
            }),
            preset("Ridges", F::Ridges, B::Stars, |f, b| {
                f.seed = 3;
                b.density = 0.3;
                b.moment = 77.0;
            }),
            preset("Orbit", F::Orbits, B::Stars, |f, b| {
                f.seed = 4;
                b.density = 0.3;
                b.moment = 40.0;
            }),
            preset("Nova", F::Nova, B::Clouds, |f, b| {
                f.seed = 2;
                b.strength = 0.55;
                b.density = 0.3;
                b.seed = 5;
            }),
            preset("Waveform", F::Waveform, B::Glow, |f, b| {
                f.seed = 3;
                b.strength = 0.5;
                b.scale = 0.8;
            }),
            preset("Galaxy", F::Galaxy, B::Stars, |f, b| {
                f.seed = 1;
                b.density = 0.35;
                b.moment = 12.0;
            }),
            preset("Aurora", F::Ridges, B::Aurora, |f, b| {
                // Ridges low enough for the curtains' hem to show above them.
                f.seed = 3;
                f.y = 0.2;
                f.warmth = 0.25;
                b.tone = Tone::Accent;
                b.moment = 8.0;
                b.strength = 0.8;
            }),
            preset("Downpour", F::Ripple, B::Rain, |f, b| {
                f.y = 0.04;
                b.moment = 30.0;
                b.density = 0.55;
                b.fade = Fade::Bottom;
            }),
            preset("Survey", F::Filament, B::Contours, |_, b| {
                b.density = 0.3;
                b.strength = 0.9;
                b.seed = 2;
            }),
            in_palette(
                "Amber",
                preset("Saturn", F::Saturn, B::Stars, |_, b| {
                    b.density = 0.3;
                    b.moment = 40.0;
                }),
            ),
            in_palette(
                "Ember",
                preset("Jupiter", F::Jupiter, B::Stars, |f, b| {
                    f.seed = 2;
                    b.density = 0.25;
                    b.moment = 40.0;
                }),
            ),
            in_palette(
                "Mars",
                preset("Mars", F::Mars, B::Stars, |f, b| {
                    f.seed = 1;
                    b.tone = Tone::Accent;
                    b.strength = 0.7;
                    b.density = 0.25;
                    b.moment = 40.0;
                }),
            ),
            in_palette(
                "Glacier",
                preset("Moon", F::Moon, B::Stars, |f, b| {
                    f.seed = 1;
                    b.tone = Tone::Accent;
                    b.density = 0.3;
                    b.moment = 40.0;
                }),
            ),
            // The Voyager records are gold.
            in_palette(
                "Amber",
                preset("Pulsar map", F::Pulsars, B::None, |_, _| {}),
            ),
            preset("Attractor", F::Attractor, B::Flow, |f, b| {
                f.seed = 1;
                b.strength = 0.6;
                b.density = 0.3;
                b.scale = 1.6;
                b.seed = 4;
            }),
            preset("Limb", F::Limb, B::MilkyWay, |f, b| {
                f.seed = 2;
                b.strength = 0.8;
                b.density = 0.3;
                b.seed = 1;
            }),
            preset("Event horizon", F::BlackHole, B::Stars, |_, b| {
                b.density = 0.3;
                b.moment = 40.0;
            }),
            in_palette(
                "Glacier",
                preset("Comet", F::Comet, B::Stars, |f, b| {
                    f.seed = 1;
                    b.density = 0.3;
                    b.moment = 40.0;
                }),
            ),
            in_palette(
                "Blueprint",
                preset("Bubble chamber", F::Tracks, B::None, |f, _| f.seed = 1),
            ),
            in_palette(
                "Dusk",
                preset("Vanishing point", F::BlackHole, B::Grid, |f, b| {
                    f.y = -0.12;
                    f.zoom = 0.8;
                    b.tone = Tone::Accent;
                    b.strength = 0.8;
                    b.density = 0.3;
                }),
            ),
            in_palette(
                "Moss",
                preset("Specimen", F::Ripple, B::Cells, |_, b| {
                    b.strength = 0.7;
                    b.density = 0.3;
                    b.seed = 3;
                }),
            ),
        ]
    }

    /// A preset by its name, in any case.
    pub fn preset(name: &str) -> Option<Recipe> {
        Self::presets()
            .into_iter()
            .find(|r| r.name.eq_ignore_ascii_case(name))
    }

    pub fn from_toml(text: &str) -> anyhow::Result<Recipe> {
        let recipe: Recipe = toml::from_str(text)?;
        Ok(recipe.sanitized())
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    pub fn load(path: &Path) -> anyhow::Result<Recipe> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::from_toml(&text).with_context(|| format!("reading {}", path.display()))
    }

    /// Writes the recipe to `path` atomically.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        crate::write_atomically(path, self.to_toml().as_bytes())
    }

    /// The recipe with every setting brought into range, so a hand-edited
    /// file cannot ask for a zero zoom or a NaN.
    pub fn sanitized(mut self) -> Recipe {
        let d = ForegroundSpec::default();
        let f = &mut self.foreground;
        clamp(&mut f.x, limits::OFFSET, d.x);
        clamp(&mut f.y, limits::OFFSET, d.y);
        clamp(&mut f.zoom, limits::ZOOM, d.zoom);
        clamp(&mut f.tilt, limits::TILT, d.tilt);
        clamp(&mut f.warmth, limits::WARMTH, d.warmth);
        f.turn = f.quarter_turns() * 90;
        let d = BackgroundSpec::default();
        let b = &mut self.background;
        clamp(&mut b.strength, limits::STRENGTH, d.strength);
        clamp(&mut b.density, limits::DENSITY, d.density);
        clamp(&mut b.scale, limits::SCALE, d.scale);
        clamp(&mut b.moment, limits::MOMENT, d.moment);
        let d = DotSpec::default();
        clamp(&mut self.dots.size, limits::DOT_SIZE, d.size);
        clamp(&mut self.dots.grid, limits::GRID, d.grid);
        self
    }

    /// A new wallpaper at random: an effect for each layer, a palette and
    /// the settings to go with them, kept to ranges that tend to look good.
    pub fn random(seed: u64) -> Recipe {
        let mut rng = Rng::new(seed);
        let fgs = &Foreground::ALL[1..];
        let foreground = if rng.chance(0.06) {
            Foreground::None
        } else {
            fgs[rng.below(fgs.len())]
        };
        // Drift and Stars suit almost anything; the rest come up less often.
        let background = match rng.f32() {
            v if v < 0.14 => Background::None,
            v if v < 0.34 => Background::Drift,
            v if v < 0.56 => Background::Stars,
            _ => {
                let rest = &Background::ALL[3..];
                rest[rng.below(rest.len())]
            }
        };
        let stock = Palette::stock();
        let palette = if rng.chance(0.4) {
            stock[0].clone()
        } else {
            stock[rng.below(stock.len())].clone()
        };
        let mut recipe = Recipe {
            name: String::new(),
            foreground: ForegroundSpec {
                effect: foreground,
                x: rng.range(-0.08, 0.08),
                y: rng.range(-0.05, 0.05),
                zoom: rng.range(0.9, 1.2),
                turn: 0,
                tilt: 0.0,
                mirror: rng.chance(0.5),
                warmth: if rng.chance(0.7) {
                    1.0
                } else {
                    rng.range(0.6, 1.4)
                },
                seed: rng.next_u64() as u32 % 1000,
            },
            background: BackgroundSpec {
                effect: background,
                tone: if foreground == Foreground::None || rng.chance(0.1) {
                    Tone::Accent
                } else {
                    Tone::Ink
                },
                strength: rng.range(0.6, 1.0),
                density: rng.range(0.25, 0.45),
                scale: rng.range(1.0, 2.0),
                moment: rng.range(0.0, 100.0).round(),
                seed: rng.next_u64() as u32 % 1000,
                fade: if rng.chance(0.75) {
                    Fade::None
                } else {
                    Fade::ALL[1 + rng.below(Fade::ALL.len() - 1)]
                },
            },
            palette,
            dots: DotSpec::default(),
        };
        recipe.name = recipe.describe();
        recipe
    }

    /// A new seed and moment for both layers, keeping everything else.
    pub fn vary(&mut self, seed: u64) {
        let mut rng = Rng::new(seed);
        self.foreground.seed = rng.next_u64() as u32 % 1000;
        self.background.seed = rng.next_u64() as u32 % 1000;
        self.background.moment = rng.range(0.0, 100.0).round();
    }

    /// "Helix over Drift", from the effects.
    pub fn describe(&self) -> String {
        match (self.foreground.effect, self.background.effect) {
            (Foreground::None, Background::None) => "Empty field".to_string(),
            (Foreground::None, b) => b.label().to_string(),
            (f, Background::None) => f.label().to_string(),
            (f, b) => format!("{} over {}", f.label(), b.label()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_unique_names_and_round_trip() {
        let presets = Recipe::presets();
        let mut names: Vec<_> = presets.iter().map(|r| r.name.to_lowercase()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), presets.len());
        for recipe in presets {
            let text = recipe.to_toml();
            assert_eq!(Recipe::from_toml(&text).unwrap(), recipe, "{text}");
            assert_eq!(recipe.clone().sanitized(), recipe);
        }
    }

    #[test]
    fn partial_and_wild_recipes_load_in_range() {
        let recipe = Recipe::from_toml(
            r##"
            name = "Mine"
            [foreground]
            effect = "ripple"
            zoom = 0.0
            turn = 450
            [background]
            effect = "rain"
            scale = -3
            [palette]
            accent = "#00ff00"
            "##,
        )
        .unwrap();
        assert_eq!(recipe.foreground.effect, Foreground::Ripple);
        assert_eq!(recipe.foreground.zoom, *limits::ZOOM.start());
        assert_eq!(recipe.foreground.turn, 90);
        assert_eq!(recipe.background.effect, Background::Rain);
        assert_eq!(recipe.background.scale, *limits::SCALE.start());
        assert_eq!(recipe.palette.accent.to_string(), "#00ff00");
        assert_eq!(recipe.palette.ground, Palette::default().ground);
        assert!(Recipe::from_toml("[foreground]\neffect = \"teapot\"").is_err());
        assert!(Recipe::from_toml("[palette]\nink = \"blue\"").is_err());
    }

    #[test]
    fn random_recipes_are_deterministic_and_valid() {
        for seed in 0..50 {
            let a = Recipe::random(seed);
            assert_eq!(a, Recipe::random(seed));
            assert_eq!(a.clone().sanitized(), a);
            assert!(!a.name.is_empty());
        }
        assert_ne!(Recipe::random(1), Recipe::random(2));
    }

    #[test]
    fn saving_and_loading_a_file() {
        let dir = std::env::temp_dir().join(format!("wallpaper-core-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mine.toml");
        let recipe = Recipe::preset("ribbon").unwrap();
        recipe.save(&path).unwrap();
        assert_eq!(Recipe::load(&path).unwrap(), recipe);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn numbers_are_written_tidily_and_read_back_exactly() {
        let mut recipe = Recipe::default();
        recipe.foreground.warmth = 1.9;
        recipe.background.density = 0.35;
        recipe.dots.grid = 0.09;
        let text = recipe.to_toml();
        for line in ["warmth = 1.9\n", "density = 0.35\n", "grid = 0.09\n"] {
            assert!(text.contains(line), "{line:?} in\n{text}");
        }
        assert_eq!(Recipe::from_toml(&text).unwrap(), recipe);
    }
}
