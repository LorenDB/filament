//! Checks before a message is sent, for mistakes that are easy to make and
//! annoying to take back: "see the attached file" with nothing attached, and
//! an empty subject. Also the names given to images pasted into the composer.
//!
//! The checks only ever ask; whether to send anyway is the person's call.

use crate::quotes::{is_attribution, is_forward_marker, is_reply_header};

/// What the person should be reminded of before the message goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SendReminders {
    /// The new text mentions an attachment, but none is attached.
    pub attachment: bool,
    /// The subject is empty.
    pub subject: bool,
}

impl SendReminders {
    /// Whether there is anything to ask about.
    pub fn any(self) -> bool {
        self.attachment || self.subject
    }
}

/// What to ask about before sending. `subject` is `None` where a subject
/// does not apply (a quick reply carries its conversation's). `check_attachment`
/// is the person's setting; when off, a missing attachment is never raised.
pub fn send_reminders(
    new_text: &str,
    subject: Option<&str>,
    has_attachments: bool,
    check_attachment: bool,
) -> SendReminders {
    SendReminders {
        attachment: check_attachment && !has_attachments && mentions_attachment(new_text),
        subject: subject.is_some_and(|s| s.trim().is_empty()),
    }
}

/// Whether the text the sender wrote in `body` talks about an attached file.
/// Quoted history, forwarded messages, the signature, code, links and file
/// names do not count.
pub fn mentions_attachment(body: &str) -> bool {
    let words = words_of(&authored_text(body));
    (0..words.len()).any(|i| {
        let hit = SINGLE.contains(&words[i].as_str())
            || PHRASES.iter().any(|phrase| {
                words
                    .get(i..i + phrase.len())
                    .is_some_and(|w| w.iter().map(String::as_str).eq(phrase.iter().copied()))
            });
        hit && !i
            .checked_sub(1)
            .is_some_and(|before| NEGATIONS.contains(&words[before].as_str()))
    })
}

/// Words that name an attachment in a message (English, German, French,
/// Spanish, Italian, Portuguese). Kept short on purpose: a wrong reminder is
/// worse than a missing one.
const SINGLE: &[&str] = &[
    "attached",
    "attachment",
    "attachments",
    "attaching",
    "enclosed",
    "pfa",
    "anbei",
    "anhang",
    "angehängt",
    "angehaengt",
    "beigefügt",
    "beigefuegt",
    "adjunto",
    "adjunta",
    "adjuntos",
    "adjuntas",
    "adjunté",
    "adjuntamos",
    "allegato",
    "allegata",
    "allegati",
    "allegate",
    "anexo",
    "anexos",
    "anexado",
    "anexei",
];

/// Phrases of several words ("ci-joint" is two).
const PHRASES: &[&[&str]] = &[
    &["pièce", "jointe"],
    &["pièces", "jointes"],
    &["piece", "jointe"],
    &["pieces", "jointes"],
    &["ci", "joint"],
    &["ci", "jointe"],
    &["ci", "jointes"],
    &["ci", "joints"],
];

/// A word before a mention that says there is no attachment ("no attachment",
/// "isn't attached": the `t` is what is left of "n't").
const NEGATIONS: &[&str] = &[
    "no", "not", "without", "nothing", "never", "t", "kein", "keine", "keinen", "ohne", "nicht",
    "sin", "sans", "pas", "senza", "sem", "non",
];

/// What the sender wrote: without `>` quotes, quoted history and forwarded
/// messages (and everything after them), the signature, and code.
fn authored_text(body: &str) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let mut out = String::new();
    let mut in_fence = false;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.starts_with('>') {
            continue;
        }
        // The signature delimiter ends the message.
        if line.trim_end() == "--" {
            break;
        }
        if is_forward_marker(trimmed) || (trimmed.starts_with('-') && is_reply_header(trimmed)) {
            break;
        }
        // "On <date>, <name> wrote:" with a quote below it opens the history.
        if is_attribution(trimmed)
            && lines[i + 1..]
                .iter()
                .map(|l| l.trim())
                .find(|l| !l.is_empty())
                .is_some_and(|l| l.starts_with('>'))
        {
            break;
        }
        out.push_str(&strip_code_spans(line));
        out.push('\n');
    }
    out
}

fn strip_code_spans(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut inside = false;
    for c in line.chars() {
        if c == '`' {
            inside = !inside;
            out.push(' ');
        } else if !inside {
            out.push(c);
        }
    }
    out
}

/// The lowercase words of `text`, leaving out links, addresses, paths and
/// file names ("report.pdf", "attachment.zip"), which are not prose.
fn words_of(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for token in text.split_whitespace() {
        let core = token.trim_matches(|c: char| !c.is_alphanumeric());
        let dotted_inside = core.char_indices().any(|(at, c)| {
            c == '.'
                && core[..at]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric)
                && core[at + 1..].chars().next().is_some_and(char::is_alphanumeric)
        });
        if token.contains("://")
            || token.contains(['@', '/', '\\'])
            || core.starts_with("www.")
            || dotted_inside
        {
            continue;
        }
        words.extend(
            token
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(|w| w.chars().flat_map(char::to_lowercase).collect::<String>()),
        );
    }
    words
}

/// The file name for an image pasted into the composer, such as
/// `pasted-image-20261203-141530.png`, with `-2`, `-3`, … added while `taken`
/// says the name is already in use.
pub fn pasted_image_file_name(
    extension: &str,
    when: &jiff::Zoned,
    taken: impl Fn(&str) -> bool,
) -> String {
    let stamp = when.strftime("%Y%m%d-%H%M%S");
    let first = format!("pasted-image-{stamp}.{extension}");
    if !taken(&first) {
        return first;
    }
    (2..)
        .map(|n| format!("pasted-image-{stamp}-{n}.{extension}"))
        .find(|name| !taken(name))
        .expect("an unused name exists")
}

/// [`pasted_image_file_name`] for this moment.
pub fn pasted_image_file_name_now(extension: &str, taken: impl Fn(&str) -> bool) -> String {
    pasted_image_file_name(extension, &jiff::Zoned::now(), taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_mentions_in_several_phrasings() {
        for text in [
            "Hi Sam,\n\nPlease find the report attached.\n\nThanks",
            "See attached.",
            "I've attached the slides.",
            "The attachment has the numbers",
            "Two attachments below, enjoy",
            "Documents enclosed.",
            "PFA the invoice",
            "ATTACHED: the contract",
            "(attached)",
            "Attached, as promised!",
            "Hallo, anbei die Rechnung.",
            "Die Datei ist im Anhang.",
            "Ich habe das Foto angehängt.",
            "Veuillez trouver ci-joint le devis.",
            "Voir la pièce jointe.",
            "Le document en pièce jointe est à jour.",
            "Te adjunto el contrato.",
            "Ver archivo adjunto.",
            "In allegato il preventivo.",
            "Segue em anexo o relatório.",
        ] {
            assert!(mentions_attachment(text), "{text}");
        }
    }

    #[test]
    fn ignores_quoted_history_forwards_and_signatures() {
        assert!(!mentions_attachment(
            "Thanks, will do.\n\nOn Mon, 1 Jan 2026, Sam <sam@example.com> wrote:\n> See attached.\n> The attachment is big"
        ));
        assert!(!mentions_attachment("Sounds good.\n\n> I attached it yesterday"));
        assert!(!mentions_attachment(
            "FYI\n\n---------- Forwarded message ----------\nFrom: Ann\n\nSee attached."
        ));
        assert!(!mentions_attachment(
            "Thanks!\n\n-----Original Message-----\nFrom: Ann\nPlease see the attached."
        ));
        assert!(!mentions_attachment(
            "Best,\nSam\n\n-- \nSam Lee\nSent with attachments in mind"
        ));
        // Quoted text is skipped, the new text above it is not.
        assert!(mentions_attachment(
            "I attached the file.\n\nOn Mon, 1 Jan 2026, Sam wrote:\n> hello"
        ));
        // An answer written between quote lines still counts.
        assert!(mentions_attachment("> Can you send it?\nYes, attached."));
    }

    #[test]
    fn ignores_links_addresses_file_names_and_code() {
        assert!(!mentions_attachment("Read https://example.com/attachment/42 first"));
        assert!(!mentions_attachment("Open www.attached.example.org"));
        assert!(!mentions_attachment("See the file attachment.pdf in the shared folder"));
        assert!(!mentions_attachment("Ask attachments@example.com"));
        assert!(!mentions_attachment("It lives in docs/attached/readme"));
        assert!(!mentions_attachment("Run `git attached` then `attachment --list`"));
        assert!(!mentions_attachment("```\nattached = true\n```\nDone."));
    }

    #[test]
    fn ignores_text_that_denies_an_attachment() {
        assert!(!mentions_attachment("There is no attachment, just text."));
        assert!(!mentions_attachment("Nothing attached yet."));
        assert!(!mentions_attachment("It isn't attached to anything."));
        assert!(!mentions_attachment("Sent without attachments."));
        assert!(!mentions_attachment("Keine Anhang nötig"));
    }

    #[test]
    fn ignores_ordinary_text() {
        for text in [
            "",
            "Lunch tomorrow?",
            "I attach great importance to this.",
            "The attacher tool is broken",
            "Mailattached is a made-up word",
            "Adjunct professor Lee",
            "Annex B is long",
        ] {
            assert!(!mentions_attachment(text), "{text}");
        }
    }

    #[test]
    fn attachment_reminder_needs_a_mention_and_no_attachments() {
        let said = "See attached.";
        let silent = "Hello";
        assert!(send_reminders(said, Some("Hi"), false, true).attachment);
        assert!(!send_reminders(said, Some("Hi"), true, true).attachment);
        assert!(!send_reminders(silent, Some("Hi"), false, true).attachment);
        // The setting turns it off.
        assert!(!send_reminders(said, Some("Hi"), false, false).attachment);
    }

    #[test]
    fn subject_reminder_is_for_an_empty_subject_only() {
        for (subject, expected) in [
            (Some(""), true),
            (Some("   "), true),
            (Some("\t\n"), true),
            (Some("Hi"), false),
            // A quick reply has no subject field to ask about.
            (None, false),
        ] {
            assert_eq!(
                send_reminders("Hello", subject, false, true).subject,
                expected,
                "{subject:?}"
            );
        }
    }

    #[test]
    fn reminders_combine_independently() {
        let said = "The invoice is attached.";
        for (text, subject, attachments, attachment_asked, subject_asked) in [
            (said, Some(""), false, true, true),
            (said, Some("Invoice"), false, true, false),
            (said, Some(""), true, false, true),
            (said, Some("Invoice"), true, false, false),
            ("Hello", Some(""), false, false, true),
            ("Hello", Some("Hi"), false, false, false),
            // Quick reply: attachments only.
            (said, None, false, true, false),
            (said, None, true, false, false),
        ] {
            let got = send_reminders(text, subject, attachments, true);
            assert_eq!(
                (got.attachment, got.subject, got.any()),
                (
                    attachment_asked,
                    subject_asked,
                    attachment_asked || subject_asked
                ),
                "{text:?} {subject:?} {attachments}"
            );
        }
    }

    #[test]
    fn pasted_image_names_carry_the_time_and_stay_unique() {
        let when: jiff::Zoned = "2026-12-03T14:15:30+01:00[Europe/Berlin]".parse().unwrap();
        assert_eq!(
            pasted_image_file_name("png", &when, |_| false),
            "pasted-image-20261203-141530.png"
        );
        assert_eq!(
            pasted_image_file_name("jpg", &when, |_| false),
            "pasted-image-20261203-141530.jpg"
        );
        let taken = [
            "pasted-image-20261203-141530.png",
            "pasted-image-20261203-141530-2.png",
        ];
        assert_eq!(
            pasted_image_file_name("png", &when, |n| taken.contains(&n)),
            "pasted-image-20261203-141530-3.png"
        );
    }
}
