//! Replying to and forwarding one message: who it goes to, the threading
//! headers, and the quoted text. A conversation answers the newest message from
//! the others (`Thread::reply_*`); a message's own menu answers that message,
//! whichever one it is (`Message::reply_fields`, `Message::forwarded_text`).

use crate::model::{Address, BodyBlock, Message};

/// Everything a reply to one message starts with.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReplyFields {
    /// The one recipient of a plain reply.
    pub to: Option<Address>,
    /// Reply-all's extra recipients (for Cc); empty for a plain reply.
    pub cc: Vec<Address>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// "On <date>, <sender> wrote:" and the message with each line marked `> `.
    pub quote: String,
}

/// A forwarded message's date as mail clients write it in the header block:
/// "Tue, 25 Nov 2025 17:19 +0100", in `now`'s time zone. Empty for a message
/// without a date.
pub fn format_forward_date(epoch: i64, now: &jiff::Zoned) -> String {
    if epoch == 0 {
        return String::new();
    }
    let Ok(ts) = jiff::Timestamp::from_second(epoch) else {
        return String::new();
    };
    ts.to_zoned(now.time_zone().clone())
        .strftime("%a, %d %b %Y %H:%M %z")
        .to_string()
}

impl Message {
    /// Who a plain reply to this message goes to: its Reply-To if present, else its
    /// From; for a message we sent, the first person we wrote to.
    pub fn reply_address(&self, self_emails: &[String]) -> Option<Address> {
        if self.is_from_any(self_emails) {
            return self.to.first().cloned();
        }
        Some(self.reply_to.first().cloned().unwrap_or_else(|| self.from.clone()))
    }

    /// Reply-all's extra recipients (meant for Cc): this message's To and Cc, minus
    /// our own addresses and the `reply_address`, deduplicated case-insensitively.
    pub fn reply_all_cc(&self, self_emails: &[String]) -> Vec<Address> {
        let mut seen: Vec<String> = self_emails
            .iter()
            .map(|e| e.trim().to_ascii_lowercase())
            .collect();
        if let Some(target) = self.reply_address(self_emails) {
            seen.push(target.email.trim().to_ascii_lowercase());
        }
        let mut out = Vec::new();
        for addr in self.to.iter().chain(self.cc.iter()) {
            let key = addr.email.trim().to_ascii_lowercase();
            if key.is_empty() || key == "unknown@unknown" || seen.contains(&key) {
                continue;
            }
            seen.push(key);
            out.push(addr.clone());
        }
        out
    }

    /// Threading headers for a reply to this message: `(In-Reply-To, References)`,
    /// with References = this message's References (or its In-Reply-To when it has
    /// none) + its Message-ID (RFC 5322 3.6.4). Ids are bare, without angle brackets.
    pub fn reply_headers(&self) -> (Option<String>, Vec<String>) {
        let inherited: Vec<String> = if self.references.is_empty() {
            self.in_reply_to.iter().cloned().collect()
        } else {
            self.references.clone()
        };
        let mut references: Vec<String> = Vec::new();
        for id in inherited.into_iter().chain(self.message_id.iter().cloned()) {
            if !id.is_empty() && !references.contains(&id) {
                references.push(id);
            }
        }
        (self.message_id.clone(), references)
    }

    /// A reply to this message, to one person or (`all`) to everyone on it.
    pub fn reply_fields(&self, self_emails: &[String], all: bool) -> ReplyFields {
        self.reply_fields_at(self_emails, all, &jiff::Zoned::now())
    }

    /// [`Self::reply_fields`] with the time zone and "today" given.
    pub fn reply_fields_at(
        &self,
        self_emails: &[String],
        all: bool,
        now: &jiff::Zoned,
    ) -> ReplyFields {
        let (in_reply_to, references) = self.reply_headers();
        ReplyFields {
            to: self.reply_address(self_emails),
            cc: if all { self.reply_all_cc(self_emails) } else { Vec::new() },
            in_reply_to,
            references,
            quote: self.quoted_for_reply(now),
        }
    }

    /// The "---------- Forwarded message ----------" block for this message: its
    /// From, its full Date (not the thread list's short time), Subject, and text.
    pub fn forwarded_text(&self, subject: &str) -> String {
        self.forwarded_text_at(subject, &jiff::Zoned::now())
    }

    /// [`Self::forwarded_text`] with the time zone given.
    pub fn forwarded_text_at(&self, subject: &str, now: &jiff::Zoned) -> String {
        let mut out = String::from("\n\n---------- Forwarded message ----------\n");
        out.push_str(&format!("From: {}\n", self.from.display_full()));
        let date = format_forward_date(self.sort_epoch, now);
        if !date.is_empty() {
            out.push_str(&format!("Date: {date}\n"));
        }
        out.push_str(&format!("Subject: {subject}\n\n"));
        for block in &self.body_blocks {
            match block {
                BodyBlock::Heading(s)
                | BodyBlock::Paragraph(s)
                | BodyBlock::Quote(s)
                | BodyBlock::Code(s) => {
                    out.push_str(s);
                    out.push_str("\n\n");
                }
                BodyBlock::BulletList(items) => {
                    for item in items {
                        out.push_str("- ");
                        out.push_str(item);
                        out.push('\n');
                    }
                    out.push('\n');
                }
                BodyBlock::Divider => out.push_str("---\n"),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FolderRole;

    const ME: &str = "me@example.com";

    fn me() -> Vec<String> {
        vec![ME.to_string()]
    }

    fn msg(id: &str, from: &str, to: &[&str], cc: &[&str]) -> Message {
        Message {
            id: id.to_string(),
            from: Address::from_email(from),
            to: to.iter().map(|e| Address::from_email(*e)).collect(),
            cc: cc.iter().map(|e| Address::from_email(*e)).collect(),
            folder: FolderRole::Inbox,
            ..Default::default()
        }
    }

    fn now() -> jiff::Zoned {
        "2026-12-03T12:00:00+01:00[Europe/Berlin]".parse().unwrap()
    }

    #[test]
    fn forward_header_has_the_messages_full_date() {
        let mut m = msg("1", "priya@northwind.example", &[ME], &[]);
        // 2025-11-25 16:19 UTC, 17:19 in Berlin.
        m.sort_epoch = 1_764_087_540;
        m.timestamp = "16:05".into();
        m.body_blocks = vec![BodyBlock::Paragraph("Hello.".into())];
        let text = m.forwarded_text_at("Stall 12", &now());
        assert!(text.contains("Date: Tue, 25 Nov 2025 17:19 +0100\n"), "{text}");
        assert!(!text.contains("16:05"), "{text}");
        assert!(text.contains("Subject: Stall 12\n\nHello.\n"), "{text}");
        assert!(text.starts_with("\n\n---------- Forwarded message ----------\nFrom: "));
    }

    #[test]
    fn forward_without_a_date_leaves_the_line_out() {
        let m = msg("1", "a@example.com", &[ME], &[]);
        assert!(!m.forwarded_text_at("Hi", &now()).contains("Date:"));
        assert_eq!(format_forward_date(0, &now()), "");
    }

    #[test]
    fn reply_fields_follow_the_chosen_message() {
        let mut old = msg("1", "alice@example.com", &[ME, "bob@example.com"], &["carol@example.com"]);
        old.message_id = Some("old@x".into());
        old.references = vec!["root@x".into()];
        old.body_blocks = vec![BodyBlock::Paragraph("Old text.".into())];
        old.sort_epoch = 1_764_087_540;
        let mut newer = msg("2", "dave@example.com", &[ME], &[]);
        newer.message_id = Some("new@x".into());
        newer.body_blocks = vec![BodyBlock::Paragraph("New text.".into())];

        let f = old.reply_fields_at(&me(), true, &now());
        assert_eq!(f.to.unwrap().email, "alice@example.com");
        let cc: Vec<_> = f.cc.iter().map(|a| a.email.as_str()).collect();
        assert_eq!(cc, ["bob@example.com", "carol@example.com"]);
        assert_eq!(f.in_reply_to.as_deref(), Some("old@x"));
        assert_eq!(f.references, ["root@x", "old@x"]);
        assert!(f.quote.contains("> Old text."), "{}", f.quote);
        assert!(!f.quote.contains("New text"), "{}", f.quote);

        let plain = newer.reply_fields_at(&me(), false, &now());
        assert_eq!(plain.to.unwrap().email, "dave@example.com");
        assert!(plain.cc.is_empty());
        assert_eq!(plain.in_reply_to.as_deref(), Some("new@x"));
    }

    #[test]
    fn replying_to_a_message_we_sent_writes_to_its_recipient() {
        let mine = msg("1", ME, &["erin@example.com", "frank@example.com"], &[]);
        let f = mine.reply_fields_at(&me(), true, &now());
        assert_eq!(f.to.unwrap().email, "erin@example.com");
        let cc: Vec<_> = f.cc.iter().map(|a| a.email.as_str()).collect();
        assert_eq!(cc, ["frank@example.com"]);
    }
}
