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
        let s = s.trim();
        let s = s.strip_prefix('#').unwrap_or(s);
        // `from_str_radix` would take a sign too.
        if !s.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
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

    pub fn to_hsl(self) -> Hsl {
        let [r, g, b] = self.0.map(|c| c as f32 / 255.0);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) / 2.0;
        let d = max - min;
        if d == 0.0 {
            return Hsl { h: 0.0, s: 0.0, l };
        }
        let s = (d / (1.0 - (2.0 * l - 1.0).abs())).min(1.0);
        let sector = if max == r {
            ((g - b) / d).rem_euclid(6.0)
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        Hsl {
            h: sector * 60.0,
            s,
            l,
        }
    }

    /// The colour `hsl` names, each channel rounded to the nearest step.
    pub fn from_hsl(hsl: Hsl) -> Self {
        let h = hsl.h.rem_euclid(360.0) / 60.0;
        let s = hsl.s.clamp(0.0, 1.0);
        let l = hsl.l.clamp(0.0, 1.0);
        let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
        let x = c * (1.0 - (h % 2.0 - 1.0).abs());
        let (r, g, b) = match h as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = l - c / 2.0;
        Self([r, g, b].map(|v| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8))
    }
}

/// A colour as hue (degrees, 0–360), saturation and lightness (0–1), the
/// terms the app's colour mixer works in.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Hsl {
    pub h: f32,
    pub s: f32,
    pub l: f32,
}

impl Hsl {
    /// `c` in HSL, with the hue of `near` where `c` has none (a grey) and its
    /// saturation too where `c` has none of that (black or white), so a mixer
    /// that passes through them keeps its place.
    pub fn of(c: Rgb, near: Hsl) -> Hsl {
        let mut hsl = c.to_hsl();
        if hsl.s == 0.0 {
            hsl.h = near.h;
            if hsl.l <= 0.0 || hsl.l >= 1.0 {
                hsl.s = near.s;
            }
        }
        hsl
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
            // A tonal palette, made for the Mars foreground: the ink is a
            // dark shade of the accent, so the accent's three strengths and
            // the ink draw four tones of one rust.
            Self::new("Mars", 0x080505, 0x9a3214, 0xf0823c),
        ]
    }

    pub fn stock_named(name: &str) -> Option<Palette> {
        Self::stock()
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
    }

    /// After a colour changed: names the palette after the stock one with
    /// all its colours, or leaves it unnamed, a palette of one's own.
    pub fn rename(&mut self) {
        self.name = Self::stock()
            .into_iter()
            .find(|s| s.ground == self.ground && s.ink == self.ink && s.accent == self.accent)
            .map(|s| s.name)
            .unwrap_or_default();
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
        assert_eq!(Rgb::parse("+ff5b3"), None);
        assert_eq!(Rgb::parse("##fff"), None);
        assert_eq!(Rgb::parse(" #FF5B37 "), Some(Rgb::hex(0xff5b37)));
    }

    #[test]
    fn colours_round_trip_through_hsl() {
        for v in (0..0x100_0000).step_by(4093) {
            let c = Rgb::hex(v);
            assert_eq!(Rgb::from_hsl(c.to_hsl()), c, "{c}");
        }
        for p in Palette::stock() {
            for c in [p.ground, p.ink, p.accent] {
                assert_eq!(Rgb::from_hsl(c.to_hsl()), c, "{c}");
            }
        }
        let red = Rgb::hex(0xff0000).to_hsl();
        assert_eq!((red.h, red.s, red.l), (0.0, 1.0, 0.5));
        let blue = Rgb::hex(0x0000ff).to_hsl();
        assert_eq!((blue.h, blue.s), (240.0, 1.0));
        // Hue wraps round.
        let hsl = Hsl {
            h: 360.0,
            s: 1.0,
            l: 0.5,
        };
        assert_eq!(Rgb::from_hsl(hsl), Rgb::hex(0xff0000));
    }

    #[test]
    fn greys_take_the_hue_they_are_given() {
        let near = Hsl {
            h: 200.0,
            s: 0.6,
            l: 0.5,
        };
        let grey = Hsl::of(Rgb::hex(0x808080), near);
        assert_eq!((grey.h, grey.s), (200.0, 0.0));
        let black = Hsl::of(Rgb::hex(0x000000), near);
        assert_eq!((black.h, black.s, black.l), (200.0, 0.6, 0.0));
        let white = Hsl::of(Rgb::hex(0xffffff), near);
        assert_eq!((white.h, white.s, white.l), (200.0, 0.6, 1.0));
        let teal = Hsl::of(Rgb::hex(0x008080), near);
        assert_eq!(teal.h, 180.0);
    }

    #[test]
    fn ink_and_accent_stand_out_from_every_stock_ground() {
        for p in Palette::stock() {
            let contrast = |a: Rgb, b: Rgb| {
                let (la, lb) = (a.luminance(), b.luminance());
                (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
            };
            // A tonal palette's ink is a darker shade of its accent, and is
            // meant to sit low against the ground.
            let (ink, accent) = (p.ink.to_hsl(), p.accent.to_hsl());
            let hue_gap = (ink.h - accent.h).rem_euclid(360.0);
            let tonal = hue_gap.min(360.0 - hue_gap) < 20.0 && ink.l < accent.l;
            let ink_min = if tonal { 2.0 } else { 4.5 };
            assert!(contrast(p.ink, p.ground) > ink_min, "{} ink", p.name);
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
