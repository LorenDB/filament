//! Colour palettes: a ground, an ink and an accent, as Filament's themes
//! draw the Braille field (`bg`, `dot` and `sig`).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// An sRGB colour, written `#rrggbb` in recipes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    pub const fn hex(v: u32) -> Self {
        Self([(v >> 16) as u8, (v >> 8) as u8, v as u8])
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches('#');
        let v = u32::from_str_radix(s, 16).ok()?;
        match s.len() {
            6 => Some(Self::hex(v)),
            // #rgb
            3 => {
                let n = |i: u32| ((v >> (8 - 4 * i)) & 0xf) as u8 * 17;
                Some(Self([n(0), n(1), n(2)]))
            }
            _ => None,
        }
    }

    /// Relative luminance (WCAG).
    pub fn luminance(self) -> f32 {
        let lin = |c: u8| {
            let v = c as f32 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let [r, g, b] = self.0;
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    /// `self` drawn at `alpha` over `ground`.
    pub fn over(self, ground: Rgb, alpha: f32) -> [u8; 3] {
        let a = alpha.clamp(0.0, 1.0);
        std::array::from_fn(|i| {
            (ground.0[i] as f32 * (1.0 - a) + self.0[i] as f32 * a).round() as u8
        })
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Rgb::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("not a #rrggbb colour: {s}")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Palette {
    /// The stock palette this came from, or empty for one of your own.
    pub name: String,
    pub ground: Rgb,
    pub ink: Rgb,
    pub accent: Rgb,
}

impl Default for Palette {
    fn default() -> Self {
        Self::stock()[0].clone()
    }
}

impl Palette {
    fn new(name: &str, ground: u32, ink: u32, accent: u32) -> Self {
        Self {
            name: name.to_string(),
            ground: Rgb::hex(ground),
            ink: Rgb::hex(ink),
            accent: Rgb::hex(accent),
        }
    }

    /// The stock palettes, Filament's own first.
    pub fn stock() -> Vec<Palette> {
        vec![
            // FilamentTheme::dark(): bg, ink (= dot), sig.
            Self::new("Filament", 0x0a0a0b, 0xecebe7, 0xff5b37),
            // FilamentTheme::light().
            Self::new("Filament Light", 0xf3f2ee, 0x111111, 0xc23211),
            Self::new("Ember", 0x110b08, 0xf1e4d6, 0xff8a3d),
            Self::new("Amber", 0x0c0a06, 0xece6d8, 0xf0a830),
            Self::new("Glacier", 0x081015, 0xe2edf2, 0x4cc3ff),
            Self::new("Moss", 0x0a0e0a, 0xe4eadf, 0x7bd88f),
            Self::new("Dusk", 0x0e0b14, 0xebe7f2, 0xb48cff),
            Self::new("Rose", 0x120a0d, 0xf2e6ea, 0xff6b9a),
            Self::new("Blueprint", 0x0a1424, 0xd7e3f4, 0xffb23f),
            Self::new("Mono", 0x0a0a0b, 0x8d9096, 0xecebe7),
            Self::new("Paper", 0xecebe5, 0x24262a, 0x2563eb),
            Self::new("Newsprint", 0xe9e6dd, 0x111111, 0x111111),
        ]
    }

    pub fn stock_named(name: &str) -> Option<Palette> {
        Self::stock()
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
    }

    /// Whether the ground is light, so the preview frames it differently.
    pub fn is_light(&self) -> bool {
        self.ground.luminance() > 0.4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_round_trip_through_hex() {
        for p in Palette::stock() {
            for c in [p.ground, p.ink, p.accent] {
                assert_eq!(Rgb::parse(&c.to_string()), Some(c));
            }
        }
        assert_eq!(Rgb::parse("#fff"), Some(Rgb([255, 255, 255])));
        assert_eq!(Rgb::parse("ff5b37"), Some(Rgb::hex(0xff5b37)));
        assert_eq!(Rgb::parse("#ff5b3"), None);
        assert_eq!(Rgb::parse("nope"), None);
    }

    #[test]
    fn ink_and_accent_stand_out_from_every_stock_ground() {
        for p in Palette::stock() {
            let contrast = |a: Rgb, b: Rgb| {
                let (la, lb) = (a.luminance(), b.luminance());
                (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
            };
            assert!(contrast(p.ink, p.ground) > 4.5, "{} ink", p.name);
            assert!(contrast(p.accent, p.ground) > 3.0, "{} accent", p.name);
        }
    }

    #[test]
    fn blending_lands_between_the_colours() {
        let ground = Rgb::hex(0x000000);
        let ink = Rgb::hex(0xffffff);
        assert_eq!(ink.over(ground, 0.0), [0, 0, 0]);
        assert_eq!(ink.over(ground, 1.0), [255, 255, 255]);
        assert_eq!(ink.over(ground, 0.5), [128, 128, 128]);
    }
}
