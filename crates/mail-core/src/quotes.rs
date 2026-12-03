//! Quoted history in replies: the earlier mail a reply repeats below itself,
//! which the reader hides behind "Show quoted text".
//!
//! Only a *trailing* quote is history. Quotes interleaved with answers (an
//! inline reply) are part of what the sender wrote and stay visible, and a
//! message that is nothing but a quote keeps it too. Forwarded messages are
//! meant to be read, so they are never hidden.

use crate::model::BodyBlock;

/// Where the trailing quoted history of a plain-text message starts, as an
/// index into `blocks`: everything from there to the end is history. `None`
/// when the message has no trailing quote, or nothing of its own above it.
///
/// History is either
/// * Outlook's header of the original message ("-----Original Message-----",
///   or a "From: … Sent: … Subject: …" block) and everything after it, or
/// * the last run of `>` quote blocks, when it ends the message, with the
///   attribution line just above it ("On <date>, <name> wrote:"). A run
///   without an attribution only counts when no other quote is above it, so
///   the last quote of an inline reply stays.
pub fn trailing_quote_start(blocks: &[BodyBlock]) -> Option<usize> {
    let start = reply_header_start(blocks).or_else(|| cited_start(blocks))?;
    let above = &blocks[..start];
    if above
        .iter()
        .any(|b| text_of(b).is_some_and(is_forward_marker))
    {
        return None;
    }
    above.iter().any(has_own_content).then_some(start)
}

/// Whether `text` introduces a quote: "On <date>, <name> wrote:",
/// "Am <date> schrieb <name>:", "Le <date>, <name> a écrit :" and the like.
/// It must end in a colon, be short, and name a date or an address.
pub fn is_attribution(text: &str) -> bool {
    let t = normalize(text);
    if t.chars().count() > 300 || !t.chars().any(|c| c.is_ascii_digit() || c == '@') {
        return false;
    }
    let Some(head) = t.strip_suffix(':') else {
        return false;
    };
    const VERBS: &[&str] = &[
        "wrote",
        "writes",
        "schrieb",
        "a écrit",
        "a ecrit",
        "escribió",
        "escribio",
        "ha scritto",
        "schreef",
        "skrev",
        "escreveu",
        "napisał",
        "napisała",
        "kirjoitti",
        "написал",
        "написала",
    ];
    VERBS.iter().any(|verb| has_phrase(head, verb))
}

/// Whether `text` opens a forwarded message: "---------- Forwarded message
/// ---------", "Begin forwarded message:", "-------- Weitergeleitete
/// Nachricht --------".
pub fn is_forward_marker(text: &str) -> bool {
    let t = normalize(text);
    let t = t.trim_start_matches(['-', '_', ' ']);
    const MARKERS: &[&str] = &[
        "forwarded message",
        "begin forwarded message",
        "weitergeleitete nachricht",
        "message transféré",
        "mensaje reenviado",
        "messaggio inoltrato",
        "doorgestuurd bericht",
    ];
    MARKERS.iter().any(|m| t.starts_with(m))
}

/// Whether `text` is the header Outlook writes above the original message:
/// "-----Original Message-----", or a block of "From: … Sent: … Subject: …"
/// (in English, German or French), maybe below a line of underscores.
pub fn is_reply_header(text: &str) -> bool {
    let t = normalize(text);
    let dashed = t.starts_with('-');
    let t = t.trim_start_matches(['-', '_', ' ']);
    const ORIGINAL: &[&str] = &[
        "original message",
        "ursprüngliche nachricht",
        "message d'origine",
        "mensaje original",
        "messaggio originale",
        "oorspronkelijk bericht",
    ];
    if dashed && ORIGINAL.iter().any(|m| t.starts_with(m)) {
        return true;
    }
    const FROM: &[&str] = &["from:", "von:", "de:"];
    const SENT: &[&str] = &[" sent:", " date:", " gesendet:", " datum:", " envoyé:"];
    const SUBJECT: &[&str] = &[" subject:", " betreff:", " objet:"];
    FROM.iter().any(|l| t.starts_with(l))
        && SENT.iter().any(|l| t.contains(l))
        && SUBJECT.iter().any(|l| t.contains(l))
}

/// Whether a subject is a forward's ("Fwd:", "FW:", "WG:", "TR :"). Its
/// quoted part is the message being passed on, so it stays visible.
pub fn is_forward_subject(subject: &str) -> bool {
    let s = normalize(subject);
    ["fwd:", "fw:", "wg:", "tr:", "rv:", "enc:"]
        .iter()
        .any(|p| s.starts_with(p))
}

/// The first Outlook reply header with something above it.
fn reply_header_start(blocks: &[BodyBlock]) -> Option<usize> {
    let at = blocks
        .iter()
        .position(|b| matches!(b, BodyBlock::Paragraph(t) if is_reply_header(t)))?;
    (at > 0).then_some(at)
}

/// The trailing run of `>` quotes, with its attribution line.
fn cited_start(blocks: &[BodyBlock]) -> Option<usize> {
    let mut end = blocks.len();
    while end > 0 && matches!(blocks[end - 1], BodyBlock::Divider) {
        end -= 1;
    }
    if !matches!(blocks.get(end.checked_sub(1)?), Some(BodyBlock::Quote(_))) {
        return None;
    }
    let mut start = end - 1;
    while start > 0 && matches!(blocks[start - 1], BodyBlock::Quote(_)) {
        start -= 1;
    }
    if start > 0 && matches!(&blocks[start - 1], BodyBlock::Paragraph(t) if is_attribution(t)) {
        return Some(start - 1);
    }
    // An inline reply: its last quote is part of the conversation.
    let interleaved = blocks[..start]
        .iter()
        .any(|b| matches!(b, BodyBlock::Quote(_)));
    (!interleaved).then_some(start)
}

fn text_of(block: &BodyBlock) -> Option<&str> {
    match block {
        BodyBlock::Heading(s)
        | BodyBlock::Paragraph(s)
        | BodyBlock::Quote(s)
        | BodyBlock::Code(s) => Some(s),
        BodyBlock::BulletList(_) | BodyBlock::Divider => None,
    }
}

/// Whether the block is text the sender wrote (not a quote or a rule).
fn has_own_content(block: &BodyBlock) -> bool {
    match block {
        BodyBlock::Heading(s) | BodyBlock::Paragraph(s) | BodyBlock::Code(s) => !is_blank(s),
        BodyBlock::BulletList(items) => items.iter().any(|i| !is_blank(i)),
        BodyBlock::Quote(_) | BodyBlock::Divider => false,
    }
}

fn is_blank(s: &str) -> bool {
    s.chars().all(|c| {
        c.is_whitespace() || matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}')
    })
}

/// Lowercase, single spaces (no-break spaces too), no space before a colon
/// (French typography puts one there).
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text
        .split(|c: char| c.is_whitespace())
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() && !word.starts_with(':') {
            out.push(' ');
        }
        out.extend(word.chars().flat_map(char::to_lowercase));
    }
    out
}

/// Whether `phrase` occurs in `text` as whole words.
fn has_phrase(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + phrase.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mime::text_to_body_blocks;

    fn start(text: &str) -> Option<usize> {
        trailing_quote_start(&text_to_body_blocks(text))
    }

    /// The blocks from the quoted history on, as plain text.
    fn hidden(text: &str) -> Vec<String> {
        let blocks = text_to_body_blocks(text);
        let at = trailing_quote_start(&blocks).expect("quoted history");
        blocks[at..]
            .iter()
            .filter_map(text_of)
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn english_attribution_and_quote_are_history() {
        let text = "Sounds good, see you Friday.\n\n\
            On Mon, Nov 24, 2025 at 9:12 AM Priya Shah <priya@northwind.example>\nwrote:\n\
            > Can we meet on Friday?\n>\n> Priya\n";
        assert_eq!(start(text), Some(1));
        let hidden = hidden(text);
        assert!(hidden[0].ends_with("wrote:"), "{hidden:?}");
        assert_eq!(hidden.len(), 2);
    }

    #[test]
    fn german_and_french_attributions() {
        let german = "Passt, danke!\n\n\
            Am 24.11.2025 um 09:12 schrieb Max Mustermann <max@example.de>:\n\
            > Treffen wir uns am Freitag?\n";
        assert_eq!(start(german), Some(1));
        let french = "Parfait, merci.\n\n\
            Le lun. 24 nov. 2025 à 09:12, Jeanne Martin <jeanne@example.fr> a écrit :\n\
            > On se voit vendredi ?\n";
        assert_eq!(start(french), Some(1));
        assert!(is_attribution(
            "Le 24/11/2025 à 09:12, Jeanne Martin a\u{a0}écrit\u{a0}:"
        ));
        assert!(is_attribution(
            "Op ma 24 nov. 2025 om 09:12 schreef Jan <jan@example.nl>:"
        ));
    }

    #[test]
    fn not_attributions() {
        assert!(!is_attribution("Here is what Sam wrote:"));
        assert!(!is_attribution("On Monday I rewrote the plan, see below:"));
        assert!(!is_attribution("On 24 Nov, Priya wrote: the plan is fine"));
    }

    #[test]
    fn outlook_header_and_everything_after_it_is_history() {
        let text = "Thanks, I'll book the room.\n\n\
            Jordan\n\n\
            -----Original Message-----\n\
            From: Priya Shah <priya@northwind.example>\n\
            Sent: Monday, November 24, 2025 9:12 AM\n\
            To: Jordan Hale <jordan@northwind.example>\n\
            Subject: Review\n\n\
            Can we meet on Friday?\n\nPriya\n";
        assert_eq!(start(text), Some(2));
        assert_eq!(hidden(text).len(), 3);

        // Outlook on the web: a rule of underscores, then the header block.
        let web = "Yes, Friday works.\n\n\
            ________________________________\n\
            From: Priya Shah <priya@northwind.example>\n\
            Sent: Monday, November 24, 2025 09:12\n\
            To: Jordan Hale\n\
            Subject: Review\n\n\
            Can we meet on Friday?\n";
        assert_eq!(start(web), Some(1));

        // German and French Outlook.
        let german = "Ja.\n\nVon: Max <max@example.de>\nGesendet: Montag, 24. November 2025 09:12\n\
            An: Jordan\nBetreff: Termin\n\nFreitag?\n";
        assert_eq!(start(german), Some(1));
        let french = "Oui.\n\nDe\u{a0}: Jeanne <jeanne@example.fr>\nEnvoyé\u{a0}: lundi 24 novembre 2025 09:12\n\
            À\u{a0}: Jordan\nObjet\u{a0}: Réunion\n\nVendredi ?\n";
        assert_eq!(start(french), Some(1));
    }

    #[test]
    fn a_lone_trailing_quote_is_history() {
        let text = "Agreed.\n\n> Should we ship on Friday?\n> I think we can.\n";
        assert_eq!(start(text), Some(1));
        // A rule after the quote doesn't make it any less trailing.
        let text = "Agreed.\n\n> Should we ship on Friday?\n\n---\n";
        assert_eq!(start(text), Some(1));
    }

    #[test]
    fn inline_replies_stay_visible() {
        let text = "On Mon, Nov 24, 2025, Priya <priya@northwind.example> wrote:\n\
            > Can we meet on Friday?\n\nYes, at 10.\n\n\
            > Should Sam join?\n\nPlease ask him.\n";
        assert_eq!(start(text), None);
        // Even when the last quote is left unanswered.
        let text = "> Can we meet on Friday?\n\nYes, at 10.\n\n> Should Sam join?\n";
        assert_eq!(start(text), None);
        // A quote in the middle of a message isn't trailing.
        let text = "Hi,\n\n> the quote\n\nand my answer.\n";
        assert_eq!(start(text), None);
    }

    #[test]
    fn a_message_that_is_only_a_quote_keeps_it() {
        assert_eq!(start("> Can we meet on Friday?\n"), None);
        let text = "On Mon, Nov 24, 2025 at 9:12 AM Priya <priya@northwind.example> wrote:\n\
            > Can we meet on Friday?\n";
        assert_eq!(start(text), None);
        let outlook =
            "-----Original Message-----\nFrom: Priya\nSent: Monday\nSubject: Review\n\nFriday?\n";
        assert_eq!(start(outlook), None);
        assert_eq!(
            start("Just a note, no quotes.\n\nSecond paragraph.\n"),
            None
        );
    }

    #[test]
    fn forwarded_messages_stay_visible() {
        let gmail = "FYI, see below.\n\n\
            ---------- Forwarded message ---------\n\
            From: Priya <priya@northwind.example>\n\
            Date: Mon, Nov 24, 2025 at 9:12 AM\n\
            Subject: Review\n\
            To: Jordan <jordan@northwind.example>\n\n\
            Can we meet on Friday?\n";
        assert_eq!(start(gmail), None);
        let apple = "FYI\n\nBegin forwarded message:\n\n> From: Priya <priya@northwind.example>\n\
            > Subject: Review\n>\n> Can we meet on Friday?\n";
        assert_eq!(start(apple), None);
        assert!(is_forward_subject("Fwd: Review"));
        assert!(is_forward_subject("FW: Review"));
        assert!(is_forward_subject("WG: Termin"));
        assert!(is_forward_subject("TR : Réunion"));
        assert!(!is_forward_subject("Re: Fwd: Review"));
        assert!(!is_forward_subject("Forward planning"));
    }

    #[test]
    fn demo_replies_have_quoted_history() {
        let store = crate::mock::seed_store();
        let blocks = |id: &str| {
            store
                .threads
                .iter()
                .flat_map(|t| &t.messages)
                .find(|m| m.id == id)
                .map(|m| m.body_blocks.clone())
                .unwrap()
        };
        assert_eq!(trailing_quote_start(&blocks("msg-102")), Some(2));
        assert_eq!(trailing_quote_start(&blocks("msg-111")), Some(3));
        // Its quote is followed by more of the sender's own text.
        assert_eq!(trailing_quote_start(&blocks("msg-101")), None);
    }

    #[test]
    fn reply_headers() {
        assert!(is_reply_header("----- Original Message -----"));
        assert!(is_reply_header(
            "-----Ursprüngliche Nachricht----- Von: Max Gesendet: Montag Betreff: X"
        ));
        assert!(!is_reply_header("Original message from the vendor, below"));
        assert!(!is_reply_header(
            "From: the start, we planned to send the subject: no."
        ));
    }
}
