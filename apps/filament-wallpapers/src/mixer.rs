//! The colour mixer: one colour of the palette (Ground, Ink or Accent) as a
//! hex field and hue, saturation and lightness sliders, opened under that
//! colour's row in the panel.

use crate::controls::Control;
use filament_ui::TextBuffer;
use wallpaper_core::{Hsl, Rgb};

pub struct Mixer {
    /// The colour being mixed: Ground, Ink or Accent.
    pub role: Control,
    /// Kept apart from the colour, so a hue lives through a trip to grey.
    pub hsl: Hsl,
    pub hex: TextBuffer,
    /// The hex field holds something that is not a colour.
    pub error: bool,
    /// The colour the mixer last made or followed.
    color: Rgb,
}

impl Mixer {
    pub fn new(role: Control, color: Rgb) -> Self {
        Self {
            role,
            hsl: color.to_hsl(),
            hex: TextBuffer::from_text(color.to_string()),
            error: false,
            color,
        }
    }

    pub fn color(&self) -> Rgb {
        self.color
    }

    /// Takes up `color` when the palette changed some other way (a swatch,
    /// a palette, undo).
    pub fn follow(&mut self, color: Rgb) {
        if color != self.color {
            self.hsl = Hsl::of(color, self.hsl);
            self.color = color;
            self.reset_hex();
        }
    }

    /// The hex field showing the colour, written out in full, again.
    pub fn reset_hex(&mut self) {
        let text = self.color.to_string();
        if self.hex.as_str() != text {
            self.hex.set_text(text);
        }
        self.error = false;
    }

    /// A slider's value.
    pub fn value(&self, control: Control) -> f32 {
        match control {
            Control::MixHue => self.hsl.h,
            Control::MixSat => self.hsl.s,
            Control::MixLight => self.hsl.l,
            _ => 0.0,
        }
    }

    /// Sets a slider, rounded to its step and kept in its range, and returns
    /// the colour that makes.
    pub fn set(&mut self, control: Control, value: f32) -> Rgb {
        if let Some(spec) = control.slider()
            && value.is_finite()
        {
            let v = ((value / spec.step).round() * spec.step)
                .clamp(*spec.range.start(), *spec.range.end());
            match control {
                Control::MixHue => self.hsl.h = v,
                Control::MixSat => self.hsl.s = v,
                Control::MixLight => self.hsl.l = v,
                _ => {}
            }
        }
        self.color = Rgb::from_hsl(self.hsl);
        self.reset_hex();
        self.color
    }

    /// After the hex field changed: the colour it now names, if it names one.
    /// A colour still being typed (`#` and up to six digits) is not an error.
    pub fn hex_edited(&mut self) -> Option<Rgb> {
        let text = self.hex.as_str();
        match Rgb::parse(text) {
            Some(color) => {
                self.error = false;
                if color != self.color {
                    self.hsl = Hsl::of(color, self.hsl);
                    self.color = color;
                }
                Some(color)
            }
            None => {
                self.error = !is_partial(text);
                None
            }
        }
    }

    /// Enter in the hex field: the colour it names, written out in full and
    /// selected, or an error for something that is not one yet.
    pub fn hex_submitted(&mut self) -> Option<Rgb> {
        let color = self.hex_edited();
        match color {
            Some(_) => {
                self.reset_hex();
                self.hex.select_all();
            }
            None => self.error = true,
        }
        color
    }

    /// Focus has left the hex field: it shows the colour again.
    pub fn settle(&mut self) {
        if self.hex.as_str() != self.color.to_string() || self.error {
            self.reset_hex();
        }
    }
}

/// Whether typed text belongs in the hex field: digits and `#`.
pub fn hex_chars(text: &str) -> bool {
    text.chars().all(|c| c.is_ascii_hexdigit() || c == '#')
}

/// The start of a colour: `#` and up to six hex digits.
fn is_partial(text: &str) -> bool {
    let t = text.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    t.len() <= 6 && t.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_hex(m: &mut Mixer, text: &str) -> Option<Rgb> {
        m.hex.set_text(text);
        m.hex_edited()
    }

    #[test]
    fn sliders_mix_a_colour_and_write_its_hex() {
        let mut m = Mixer::new(Control::Accent, Rgb::hex(0xff0000));
        assert_eq!(m.value(Control::MixHue), 0.0);
        assert_eq!(m.value(Control::MixSat), 1.0);
        assert_eq!(m.value(Control::MixLight), 0.5);
        assert_eq!(m.set(Control::MixHue, 120.4), Rgb::hex(0x00ff00));
        assert_eq!(m.value(Control::MixHue), 120.0);
        assert_eq!(m.hex.as_str(), "#00ff00");
        // Out of range and not a number: kept in range, or left alone.
        m.set(Control::MixLight, 7.0);
        assert_eq!(m.color(), Rgb::hex(0xffffff));
        m.set(Control::MixLight, f32::NAN);
        assert_eq!(m.value(Control::MixLight), 1.0);
    }

    #[test]
    fn the_hue_lives_through_grey() {
        let mut m = Mixer::new(Control::Ground, Rgb::hex(0x3366cc));
        let hue = m.value(Control::MixHue);
        assert_eq!(m.set(Control::MixSat, 0.0), Rgb::hex(0x808080));
        m.set(Control::MixLight, 0.0);
        m.set(Control::MixSat, 0.5);
        m.set(Control::MixLight, 0.5);
        assert_eq!(m.value(Control::MixHue), hue);
        assert_ne!(m.color().to_hsl().s, 0.0);
        // Following a grey from elsewhere keeps the hue too.
        m.follow(Rgb::hex(0x777777));
        assert_eq!(m.value(Control::MixHue), hue);
        assert_eq!(m.hex.as_str(), "#777777");
    }

    #[test]
    fn the_hex_field_takes_whole_colours_and_flags_the_rest() {
        let mut m = Mixer::new(Control::Ink, Rgb::hex(0xecebe7));
        assert_eq!(type_hex(&mut m, "#12"), None);
        assert!(!m.error, "still being typed");
        assert_eq!(type_hex(&mut m, "#123456"), Some(Rgb::hex(0x123456)));
        assert_eq!(m.color(), Rgb::hex(0x123456));
        assert_eq!(type_hex(&mut m, " FFF "), Some(Rgb::hex(0xffffff)));
        assert_eq!(type_hex(&mut m, "#1234567"), None);
        assert!(m.error);
        assert_eq!(type_hex(&mut m, "blue"), None);
        assert!(m.error);
        // Leaving the field puts the colour back.
        m.settle();
        assert_eq!(m.hex.as_str(), "#ffffff");
        assert!(!m.error);
        // Enter writes a short colour out in full, and flags a partial one.
        type_hex(&mut m, "#abc");
        assert_eq!(m.hex_submitted(), Some(Rgb::hex(0xaabbcc)));
        assert_eq!(m.hex.as_str(), "#aabbcc");
        type_hex(&mut m, "#ab");
        assert_eq!(m.hex_submitted(), None);
        assert!(m.error);
    }

    #[test]
    fn typed_characters_are_filtered() {
        assert!(hex_chars("#a0F"));
        assert!(!hex_chars("g"));
        assert!(!hex_chars(" "));
    }
}
