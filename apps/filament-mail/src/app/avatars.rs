//! Sender avatars: a square with the sender's initials on a colour that is the
//! same for the same address every time.
//!
//! Drawn locally from the name and address only: nothing is fetched (no Gravatar,
//! BIMI or favicons), so reading mail tells no server who read it.

use super::*;
use gpui::{Div, Hsla, hsla};
use mail_core::Thread;
use unicode_segmentation::UnicodeSegmentation;

/// Background hues, in degrees. Spread around the wheel, with enough saturation
/// to tell apart and little enough to sit quietly beside the orange accent.
const HUES: [f32; 9] = [8.0, 32.0, 52.0, 100.0, 150.0, 185.0, 215.0, 265.0, 320.0];

/// What an avatar looks like.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Avatar {
    /// One or two grapheme clusters: "PS", "É", "🎉", or "?".
    pub initials: String,
    pub bg: Hsla,
    /// The initials' colour, at least 4.5:1 on `bg`.
    pub fg: Hsla,
}

impl Avatar {
    /// The avatar for `address`.
    pub(super) fn of(address: &Address, theme: &FilamentTheme) -> Self {
        let key = address.email.trim().to_lowercase();
        Self {
            initials: initials(address.name.as_deref().unwrap_or(""), &address.email),
            bg: background(hue_index(&key), theme.mode),
            fg: theme.ink,
        }
    }

    /// The square: `size` px a side, its text `text` px (a little smaller for two
    /// letters so they fit).
    pub(super) fn render(&self, size: f32, text: f32, theme: &FilamentTheme) -> Div {
        let two = self.initials.graphemes(true).count() > 1;
        div()
            .w(px(size))
            .h(px(size))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .bg(self.bg)
            .text_color(self.fg)
            .text_size(theme.sz(if two { text * 0.88 } else { text }))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .child(self.initials.clone())
    }
}

/// The person a conversation's avatar stands for: its latest message's sender,
/// or, for mail the user sent, the first person it went to.
pub(super) fn subject<'a>(thread: &'a Thread, self_emails: &[String]) -> Option<&'a Address> {
    let latest = thread.messages.last()?;
    if latest.is_from_any(self_emails)
        && let Some(to) = latest.to.first()
    {
        return Some(to);
    }
    Some(&latest.from)
}

/// Which of the palette's hues `key` (a lowercase address) gets. FNV-1a, so the
/// answer never changes between runs or releases.
fn hue_index(key: &str) -> usize {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in key.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash % HUES.len() as u64) as usize
}

/// A hue's fill: pale in the light theme, deep in the dark one, so the theme's
/// own `ink` reads on it.
fn background(index: usize, mode: ThemeMode) -> Hsla {
    let hue = HUES[index % HUES.len()] / 360.0;
    match mode {
        ThemeMode::Light => hsla(hue, 0.55, 0.80, 1.0),
        ThemeMode::Dark => hsla(hue, 0.42, 0.27, 1.0),
    }
}

/// Up to two initials for a sender: the first letters of the first two words of
/// the name, else of the address's local part ("jane.smith@" gives "JS").
pub(super) fn initials(name: &str, email: &str) -> String {
    // A display name that is only an address ("jane@x.com") is not a name.
    let name = name.trim();
    let from_name = if name.contains('@') {
        String::new()
    } else {
        word_initials(name)
    };
    if !from_name.is_empty() {
        return from_name;
    }
    let local = email.trim().split('@').next().unwrap_or("");
    let local = local.split('+').next().unwrap_or("");
    let from_address = word_initials(local);
    if from_address.is_empty() {
        "?".to_string()
    } else {
        from_address
    }
}

/// The first letter of each of the first two words, capitalised. Words are split
/// at spaces and at `.`, `_`, `-` (for address parts).
fn word_initials(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || matches!(c, '.' | '_' | '-' | ',' | '/'))
        .filter_map(first_mark)
        .take(2)
        .collect()
}

/// The first grapheme cluster of `word` that is a letter, digit or emoji, upper-
/// cased: quotes, brackets and other punctuation before it are skipped.
fn first_mark(word: &str) -> Option<String> {
    word.graphemes(true)
        .find(|g| {
            g.chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || is_pictographic(c))
        })
        .map(|g| g.to_uppercase())
}

/// Emoji and other pictographs, which are not alphanumeric but make a fine initial.
fn is_pictographic(c: char) -> bool {
    matches!(u32::from(c),
        0x00A9 | 0x00AE
        | 0x203C | 0x2049 | 0x2122 | 0x2139
        | 0x2190..=0x21FF
        | 0x2300..=0x23FF
        | 0x2460..=0x24FF
        | 0x25A0..=0x27BF
        | 0x2900..=0x297F
        | 0x2B00..=0x2BFF
        | 0x1F000..=0x1FAFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn people() -> Vec<Address> {
        vec![
            Address::new("Priya Shah", "priya@northwind.example"),
            Address::from_email("jane.smith@example.com"),
            Address::from_email("noreply@example.com"),
            Address::new("", "x@y.z"),
            Address::new("山田 太郎", "yamada@example.jp"),
            Address::new("Ünal Çelik", "u@example.tr"),
            Address::new("🎉 Party", "party@example.com"),
            Address::from_email("a+b@example.com"),
            Address::from_email("someone@example.org"),
            Address::from_email("no-reply@github.com"),
        ]
    }

    #[test]
    fn initials_come_from_the_name() {
        assert_eq!(initials("Priya Shah", "p@x.com"), "PS");
        assert_eq!(initials("ada lovelace", "a@x.com"), "AL");
        assert_eq!(initials("Mary Jane Watson", "m@x.com"), "MJ");
        assert_eq!(initials("Cher", "c@x.com"), "C");
        assert_eq!(initials("  \"Élise\"  ", "e@x.com"), "É");
        assert_eq!(initials("\"Smith, John\"", "j@x.com"), "SJ");
        assert_eq!(initials("(Acme) Billing", "b@x.com"), "AB");
        assert_eq!(initials("42 Club", "c@x.com"), "4C");
        assert_eq!(initials("Jean-Luc Picard", "j@x.com"), "JL");
    }

    #[test]
    fn initials_fall_back_to_the_address() {
        assert_eq!(initials("", "jane.smith@example.com"), "JS");
        assert_eq!(initials("", "noreply@example.com"), "N");
        assert_eq!(initials("", "no-reply@github.com"), "NR");
        assert_eq!(initials("", "a_b@example.com"), "AB");
        assert_eq!(initials("", "tom+news@example.com"), "T");
        assert_eq!(initials("   ", "bob@example.com"), "B");
        // A "name" that is the address itself.
        assert_eq!(
            initials("jane.smith@example.com", "jane.smith@example.com"),
            "JS"
        );
    }

    #[test]
    fn initials_survive_empty_and_symbol_only_input() {
        assert_eq!(initials("", ""), "?");
        assert_eq!(initials("…", ""), "?");
        assert_eq!(initials("", "@example.com"), "?");
        assert_eq!(initials("---", "..@x.com"), "?");
        // Punctuation in the name does not hide a usable address.
        assert_eq!(initials("…", "carol@example.com"), "C");
    }

    #[test]
    fn initials_take_whole_graphemes_in_any_script() {
        // CJK: one cluster per word, never half a character.
        assert_eq!(initials("山田 太郎", "y@x.jp"), "山太");
        assert_eq!(initials("山田太郎", "y@x.jp"), "山");
        assert_eq!(initials("Ёлка Палкина", "e@x.ru"), "ЁП");
        assert_eq!(initials("محمد علي", "m@x.eg"), "مع");
        // A letter and its combining accent are one cluster (e + U+0301).
        assert_eq!(initials("e\u{301}cole normale", "e@x.fr"), "E\u{301}N");
        assert_eq!(initials("ünal", "u@x.tr"), "Ü");
        // Emoji: a whole sequence, not its first scalar value.
        assert_eq!(initials("🎉 Party", "p@x.com"), "🎉P");
        assert_eq!(initials("👩‍💻 Dev", "d@x.com"), "👩‍💻D");
        assert_eq!(initials("👍🏽", "t@x.com"), "👍🏽");
        assert_eq!(initials("🇳🇴 Norge", "n@x.no"), "🇳🇴N");
    }

    #[test]
    fn hues_are_deterministic_and_case_blind() {
        let a = Address::new("Priya Shah", "Priya@Northwind.example");
        let b = Address::from_email(" priya@northwind.example ");
        let theme = FilamentTheme::light();
        assert_eq!(Avatar::of(&a, &theme).bg, Avatar::of(&b, &theme).bg);
        // The hash is fixed, so a colour never changes between releases.
        assert_eq!(
            hue_index("priya@northwind.example"),
            hue_index("priya@northwind.example")
        );
        assert_eq!(hue_index(""), 0xcbf29ce484222325u64 as usize % HUES.len());
        // Different senders do not all share one colour.
        let hues: std::collections::HashSet<usize> = (0..50)
            .map(|i| hue_index(&format!("user{i}@example.com")))
            .collect();
        assert!(hues.len() >= 6, "{hues:?}");
        assert!(hues.iter().all(|&h| h < HUES.len()));
    }

    #[test]
    fn colours_differ_between_themes() {
        let who = Address::new("Priya Shah", "priya@northwind.example");
        let light = Avatar::of(&who, &FilamentTheme::light());
        let dark = Avatar::of(&who, &FilamentTheme::dark());
        assert_ne!(light.bg, dark.bg);
        assert_eq!(light.initials, dark.initials);
    }

    fn luminance(color: Hsla) -> f32 {
        let rgb = color.to_rgb();
        let channel = |c: f32| {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
    }

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn initials_are_readable_on_every_colour_in_both_themes() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let theme = FilamentTheme::from_mode(mode);
            for (index, hue) in HUES.iter().enumerate() {
                let bg = background(index, mode);
                let ratio = contrast(theme.ink, bg);
                assert!(ratio >= 4.5, "{mode:?} hue {hue} has contrast {ratio:.2}");
                // The square also stands out from the row it sits on.
                assert!(
                    contrast(bg, theme.surf) >= 1.15 || contrast(bg, theme.bg) >= 1.15,
                    "{mode:?} hue {hue} vanishes into the list"
                );
            }
            for person in people() {
                let avatar = Avatar::of(&person, &theme);
                assert!(contrast(avatar.fg, avatar.bg) >= 4.5);
            }
        }
    }

    #[test]
    fn sent_mail_shows_the_recipient() {
        let me = vec!["me@example.com".to_string()];
        let from_me = Message {
            from: Address::new("Me", "me@example.com"),
            to: vec![Address::new("Bob", "bob@example.com")],
            ..Default::default()
        };
        let from_bob = Message {
            from: Address::new("Bob", "bob@example.com"),
            to: vec![Address::new("Me", "me@example.com")],
            ..Default::default()
        };
        let thread = |messages| Thread {
            messages,
            ..Default::default()
        };
        assert_eq!(
            subject(&thread(vec![from_me.clone()]), &me).unwrap().email,
            "bob@example.com"
        );
        assert_eq!(
            subject(&thread(vec![from_bob.clone()]), &me).unwrap().email,
            "bob@example.com"
        );
        // The latest message decides.
        assert_eq!(
            subject(&thread(vec![from_bob, from_me.clone()]), &me)
                .unwrap()
                .email,
            "bob@example.com"
        );
        // A message to nobody (a new draft) falls back to the sender.
        let draft = Message {
            to: vec![],
            ..from_me
        };
        assert_eq!(
            subject(&thread(vec![draft]), &me).unwrap().email,
            "me@example.com"
        );
        assert!(subject(&thread(vec![]), &me).is_none());
    }
}
