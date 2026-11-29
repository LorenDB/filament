use crate::model::{Address, Attachment, BodyBlock, FolderRole};
use mail_parser::{DateTime, Mailbox, MessageParser, PartKind};

#[derive(Debug, Clone)]
pub struct ParsedAttachment {
    pub meta: Attachment,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ParsedEmail {
    pub id: String,
    pub account_id: String,
    pub folder: FolderRole,
    pub imap_mailbox: String,
    pub imap_uid: u32,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    /// Full References list, oldest ancestor first, bare ids.
    pub references: Vec<String>,
    /// Fallback thread key, used only when the message has no Message-ID,
    /// References or In-Reply-To (the DB assigns real thread keys).
    pub thread_key: String,
    pub subject: String,
    pub snippet: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// Only present on messages we wrote (drafts, our Sent copies); never on received mail.
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub timestamp: String,
    pub sort_epoch: i64,
    pub unread: bool,
    pub flagged: bool,
    pub body_blocks: Vec<BodyBlock>,
    pub raw_html: Option<String>,
    pub has_remote_images: bool,
    pub attachments: Vec<ParsedAttachment>,
}

fn mailbox_to_address(mb: Mailbox<'_>) -> Address {
    let email = mb.address().unwrap_or("unknown@unknown").to_string();
    match mb.name() {
        Some(name) if !name.trim().is_empty() => Address::new(name.trim(), email),
        _ => Address::from_email(email),
    }
}

/// Strips one reply/forward prefix ("Re:", "RE[2]:", "Fwd:", "AW:", ...)
/// from the start of `s`, returning the rest.
fn strip_reply_prefix(s: &str) -> Option<&str> {
    const PREFIXES: [&str; 9] = ["re", "fwd", "fw", "aw", "wg", "sv", "vs", "antw", "odp"];
    let lower = s.to_ascii_lowercase();
    for prefix in PREFIXES {
        let Some(rest) = lower.strip_prefix(prefix) else {
            continue;
        };
        let mut rest = rest.trim_start();
        // Counted forms: "Re[2]:" / "Re(2):".
        if let Some(inner) = rest.strip_prefix('[').or_else(|| rest.strip_prefix('(')) {
            let digits = inner.chars().take_while(char::is_ascii_digit).count();
            let after = &inner[digits..];
            if digits > 0 && (after.starts_with(']') || after.starts_with(')')) {
                rest = after[1..].trim_start();
            }
        }
        if let Some(rest) = rest.strip_prefix(':') {
            return Some(&s[s.len() - rest.len()..]);
        }
    }
    None
}

pub fn normalize_subject(subj: &str) -> String {
    let mut s = subj.trim();
    while let Some(rest) = strip_reply_prefix(s) {
        s = rest.trim_start();
    }
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    if clean.is_empty() {
        "(no subject)".to_string()
    } else {
        clean
    }
}

/// Bare form of a Message-ID / Content-ID: trimmed, without angle brackets
/// or whitespace. `None` if nothing is left.
pub fn normalize_msg_id(raw: &str) -> Option<String> {
    let id: String = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if id.is_empty() { None } else { Some(id) }
}

pub fn is_synthetic_plain_html(html: &str) -> bool {
    let trimmed = html.trim();
    let Some(inner) = trimmed
        .strip_prefix("<html><body>")
        .and_then(|s| s.strip_suffix("</body></html>"))
    else {
        return false;
    };
    let mut rest = inner;
    while let Some(pos) = rest.find('<') {
        let after = &rest[pos..];
        if !after.starts_with("<br/>") {
            return false;
        }
        rest = &after["<br/>".len()..];
    }
    true
}

pub fn detect_remote_images(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(idx) = lower[pos..].find("<img") {
        let start = pos + idx;
        let end = lower[start..].find('>').map(|e| start + e).unwrap_or(lower.len());
        let tag = &lower[start..end];
        if tag.contains("https://") || tag.contains("http://") {
            return true;
        }
        pos = end;
    }
    false
}

pub fn text_to_body_blocks(text: &str) -> Vec<BodyBlock> {
    let mut blocks = Vec::new();
    let mut para_buf: Vec<String> = Vec::new();
    let mut quote_buf: Vec<String> = Vec::new();
    let mut bullet_buf: Vec<String> = Vec::new();
    let mut code_buf: Vec<String> = Vec::new();
    let mut in_code = false;

    let flush_para = |buf: &mut Vec<String>, out: &mut Vec<BodyBlock>| {
        if !buf.is_empty() {
            out.push(BodyBlock::Paragraph(buf.join(" ")));
            buf.clear();
        }
    };
    let flush_quote = |buf: &mut Vec<String>, out: &mut Vec<BodyBlock>| {
        if !buf.is_empty() {
            out.push(BodyBlock::Quote(buf.join("\n")));
            buf.clear();
        }
    };
    let flush_bullets = |buf: &mut Vec<String>, out: &mut Vec<BodyBlock>| {
        if !buf.is_empty() {
            out.push(BodyBlock::BulletList(std::mem::take(buf)));
        }
    };

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();

        if trimmed.starts_with("```") {
            flush_para(&mut para_buf, &mut blocks);
            flush_quote(&mut quote_buf, &mut blocks);
            flush_bullets(&mut bullet_buf, &mut blocks);
            if in_code {
                if !code_buf.is_empty() {
                    blocks.push(BodyBlock::Code(code_buf.join("\n")));
                    code_buf.clear();
                }
                in_code = false;
            } else {
                in_code = true;
            }
            continue;
        }

        if in_code {
            code_buf.push(line.to_string());
            continue;
        }

        if trimmed.is_empty() {
            flush_para(&mut para_buf, &mut blocks);
            flush_quote(&mut quote_buf, &mut blocks);
            flush_bullets(&mut bullet_buf, &mut blocks);
            continue;
        }

        if trimmed == "---" || trimmed == "___" || trimmed == "***" {
            flush_para(&mut para_buf, &mut blocks);
            flush_quote(&mut quote_buf, &mut blocks);
            flush_bullets(&mut bullet_buf, &mut blocks);
            blocks.push(BodyBlock::Divider);
            continue;
        }

        if let Some(quoted) = trimmed.strip_prefix('>') {
            flush_para(&mut para_buf, &mut blocks);
            flush_bullets(&mut bullet_buf, &mut blocks);
            quote_buf.push(quoted.trim_start().to_string());
            continue;
        }

        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("• "))
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("· "))
        {
            flush_para(&mut para_buf, &mut blocks);
            flush_quote(&mut quote_buf, &mut blocks);
            bullet_buf.push(item.trim().to_string());
            continue;
        }

        flush_quote(&mut quote_buf, &mut blocks);
        flush_bullets(&mut bullet_buf, &mut blocks);
        para_buf.push(trimmed.to_string());
    }

    if in_code && !code_buf.is_empty() {
        blocks.push(BodyBlock::Code(code_buf.join("\n")));
    }
    flush_para(&mut para_buf, &mut blocks);
    flush_quote(&mut quote_buf, &mut blocks);
    flush_bullets(&mut bullet_buf, &mut blocks);

    if blocks.is_empty() {
        blocks.push(BodyBlock::Paragraph("(empty message)".to_string()));
    }
    blocks
}

fn escape_html_inline(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_inline_md(s: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '*' {
            if let Some(rel) = chars[i + 2..].windows(2).position(|w| w == ['*', '*']) {
                let inner: String = chars[i + 2..i + 2 + rel].iter().collect();
                out.push_str("<strong>");
                out.push_str(&escape_html_inline(&inner));
                out.push_str("</strong>");
                i += rel + 4;
                continue;
            }
        }
        if chars[i] == '*' {
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == '*') {
                let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                out.push_str("<em>");
                out.push_str(&escape_html_inline(&inner));
                out.push_str("</em>");
                i += rel + 2;
                continue;
            }
        }
        if chars[i] == '`' {
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == '`') {
                let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                out.push_str("<code style=\"background:#eceae4;padding:1px 4px;font-family:monospace\">");
                out.push_str(&escape_html_inline(&inner));
                out.push_str("</code>");
                i += rel + 2;
                continue;
            }
        }
        if chars[i] == '[' {
            let rest: String = chars[i + 1..].iter().collect();
            if let Some(close_br) = rest.find("](") {
                let after = &rest[close_br + 2..];
                if let Some(close_par) = after.find(')') {
                    let label = &rest[..close_br];
                    let url = &after[..close_par];
                    if url.starts_with("http://")
                        || url.starts_with("https://")
                        || url.starts_with("mailto:")
                    {
                        out.push_str("<a href=\"");
                        out.push_str(&escape_html_inline(url));
                        out.push_str("\">");
                        out.push_str(&escape_html_inline(label));
                        out.push_str("</a>");
                        i += 1 + close_br + 2 + close_par + 1;
                        continue;
                    }
                }
            }
        }
        match chars[i] {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
        i += 1;
    }
    out
}

pub fn markdown_to_simple_html(md: &str) -> String {
    let mut html = String::from("<div style=\"font-family:sans-serif;line-height:1.55\">");
    let mut in_list = false;
    let mut in_code = false;

    for raw_line in md.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();

        if trimmed.starts_with("```") {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            if in_code {
                html.push_str("</code></pre>");
                in_code = false;
            } else {
                html.push_str("<pre style=\"background:#f3f2ee;padding:10px;border:1px solid #d6d4cc;font-family:monospace\"><code>");
                in_code = true;
            }
            continue;
        }

        if in_code {
            html.push_str(&escape_html_inline(line));
            html.push('\n');
            continue;
        }

        if trimmed.is_empty() {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            continue;
        }

        if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            if !in_list {
                html.push_str("<ul>");
                in_list = true;
            }
            html.push_str("<li>");
            html.push_str(&render_inline_md(item));
            html.push_str("</li>");
            continue;
        }

        if in_list {
            html.push_str("</ul>");
            in_list = false;
        }

        if let Some(q) = trimmed.strip_prefix("> ") {
            html.push_str("<blockquote style=\"border-left:2px solid #85827a;padding-left:10px;margin:8px 0;color:#5c5a55\">");
            html.push_str(&render_inline_md(q));
            html.push_str("</blockquote>");
        } else {
            html.push_str("<p>");
            html.push_str(&render_inline_md(trimmed));
            html.push_str("</p>");
        }
    }

    if in_list {
        html.push_str("</ul>");
    }
    if in_code {
        html.push_str("</code></pre>");
    }
    html.push_str("</div>");
    html
}

fn format_datetime(dt: DateTime) -> (String, i64) {
    let formatted = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        dt.year, dt.month, dt.day, dt.hour, dt.minute
    );
    (formatted, dt.to_timestamp())
}

pub fn parse_rfc822(
    raw: &[u8],
    account_id: &str,
    folder: FolderRole,
    imap_mailbox: &str,
    imap_uid: u32,
    unread: bool,
    flagged: bool,
) -> ParsedEmail {
    let id = format!("{account_id}:{imap_mailbox}:{imap_uid}");
    let Some(msg) = MessageParser::new().parse(raw) else {
        return ParsedEmail {
            id,
            account_id: account_id.to_string(),
            folder,
            imap_mailbox: imap_mailbox.to_string(),
            imap_uid,
            message_id: None,
            in_reply_to: None,
            references: Vec::new(),
            thread_key: format!("uid:{imap_mailbox}:{imap_uid}"),
            subject: "(unparseable message)".to_string(),
            snippet: "Could not decode RFC 5322 payload.".to_string(),
            from: Address::from_email("unknown@unknown"),
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            reply_to: Vec::new(),
            timestamp: "unknown".to_string(),
            sort_epoch: imap_uid as i64,
            unread,
            flagged,
            body_blocks: vec![BodyBlock::Paragraph(
                "Could not decode RFC 5322 payload.".to_string(),
            )],
            raw_html: None,
            has_remote_images: false,
            attachments: Vec::new(),
        };
    };

    let subject = msg
        .subject()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "(no subject)".to_string());

    let from = msg
        .from()
        .into_iter()
        .flat_map(|addr| addr.mailboxes())
        .next()
        .map(mailbox_to_address)
        .unwrap_or_else(|| Address::from_email("unknown@unknown"));

    let to: Vec<Address> = msg
        .to()
        .into_iter()
        .flat_map(|addr| addr.mailboxes())
        .map(mailbox_to_address)
        .collect();

    let cc: Vec<Address> = msg
        .cc()
        .into_iter()
        .flat_map(|addr| addr.mailboxes())
        .map(mailbox_to_address)
        .collect();

    let bcc: Vec<Address> = msg
        .bcc()
        .into_iter()
        .flat_map(|addr| addr.mailboxes())
        .map(mailbox_to_address)
        .collect();

    let reply_to: Vec<Address> = msg
        .reply_to()
        .into_iter()
        .flat_map(|addr| addr.mailboxes())
        .filter(|mb| mb.address().is_some())
        .map(mailbox_to_address)
        .collect();

    let (timestamp, sort_epoch) = msg
        .date()
        .map(format_datetime)
        .unwrap_or_else(|| ("unknown".to_string(), imap_uid as i64));

    let message_id = msg.message_id().and_then(normalize_msg_id);
    let in_reply_to = msg
        .in_reply_to()
        .and_then(|list| list.iter().find_map(normalize_msg_id));
    let mut references: Vec<String> = Vec::new();
    for id in msg
        .references()
        .into_iter()
        .flat_map(|list| list.iter().filter_map(normalize_msg_id).collect::<Vec<_>>())
    {
        if Some(&id) != message_id.as_ref() && !references.contains(&id) {
            references.push(id);
        }
    }

    let thread_key = format!("subj:{}", normalize_subject(&subject));

    let plain_combined = msg
        .text_bodies()
        .map(|cow| cow.into_owned())
        .collect::<Vec<_>>()
        .join("\n\n");

    let html_combined = {
        let parts: Vec<String> = msg
            .html_body()
            .filter(|part| matches!(part.kind(), PartKind::Html))
            .filter_map(|part| part.text().map(|cow| cow.into_owned()))
            .collect();
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n"))
        }
    };

    let has_remote_images = html_combined
        .as_deref()
        .map(detect_remote_images)
        .unwrap_or(false);

    let body_blocks = text_to_body_blocks(&plain_combined);
    let snippet = plain_combined
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('>'))
        .unwrap_or("")
        .chars()
        .take(160)
        .collect::<String>();

    let mut attachments = Vec::new();
    for part in msg.attachments() {
        let content_id = part.content_id().and_then(normalize_msg_id);
        let mime_type = part
            .content_type()
            .map(|ct| match ct.subtype() {
                Some(sub) => format!("{}/{}", ct.ctype(), sub),
                None => ct.ctype().to_string(),
            })
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let filename = part
            .attachment_name()
            .map(|s| s.to_string())
            .or_else(|| {
                if mime_type.eq_ignore_ascii_case("message/rfc822") {
                    Some("message.eml".to_string())
                } else {
                    content_id.clone()
                }
            })
            .unwrap_or_else(|| "attachment.bin".to_string());
        let bytes = part.decoded().into_owned();
        let size_bytes = bytes.len() as u64;
        attachments.push(ParsedAttachment {
            meta: Attachment {
                filename,
                mime_type,
                size_bytes,
                content_id,
                inline: part.is_inline(),
            },
            bytes,
        });
    }

    ParsedEmail {
        id,
        account_id: account_id.to_string(),
        folder,
        imap_mailbox: imap_mailbox.to_string(),
        imap_uid,
        message_id,
        in_reply_to,
        references,
        thread_key,
        subject,
        snippet,
        from,
        to,
        cc,
        bcc,
        reply_to,
        timestamp,
        sort_epoch,
        unread,
        flagged,
        body_blocks,
        raw_html: html_combined,
        has_remote_images,
        attachments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_subject_strips_reply_and_forward_prefixes() {
        assert_eq!(normalize_subject("Hello"), "hello");
        assert_eq!(normalize_subject("Re: Hello"), "hello");
        assert_eq!(normalize_subject("RE:Hello"), "hello");
        assert_eq!(normalize_subject("Re: Re: re:  Hello"), "hello");
        assert_eq!(normalize_subject("Fwd: Re: Hello"), "hello");
        assert_eq!(normalize_subject("FW: Hello"), "hello");
        assert_eq!(normalize_subject("Re[2]: Hello"), "hello");
        assert_eq!(normalize_subject("Re(3): Hello"), "hello");
        assert_eq!(normalize_subject("Re : Hello"), "hello");
        assert_eq!(normalize_subject("AW: WG: Hello"), "hello");
        assert_eq!(normalize_subject("SV: Hello"), "hello");
    }

    #[test]
    fn normalize_subject_edge_cases() {
        assert_eq!(normalize_subject(""), "(no subject)");
        assert_eq!(normalize_subject("   "), "(no subject)");
        assert_eq!(normalize_subject("Re:"), "(no subject)");
        assert_eq!(normalize_subject("Re: Fwd:  "), "(no subject)");
        // Words that merely start like a prefix are kept.
        assert_eq!(normalize_subject("Really: big news"), "really: big news");
        assert_eq!(normalize_subject("Fwiw: notes"), "fwiw: notes");
        assert_eq!(normalize_subject("Review: draft"), "review: draft");
        // A prefix in the middle is not a prefix.
        assert_eq!(normalize_subject("Hello Re: there"), "hello re: there");
        // Whitespace is collapsed; non-ASCII is lowercased without panicking.
        assert_eq!(normalize_subject("  Re:   Grüße   aus   Köln "), "grüße aus köln");
        assert_eq!(normalize_subject("Re: ÜBER"), "über");
        assert_eq!(normalize_subject("Re[x]: odd"), "re[x]: odd");
    }

    #[test]
    fn normalize_msg_id_strips_brackets_and_whitespace() {
        assert_eq!(normalize_msg_id(" <abc@x.y> ").as_deref(), Some("abc@x.y"));
        assert_eq!(normalize_msg_id("abc@x.y").as_deref(), Some("abc@x.y"));
        assert_eq!(normalize_msg_id("<>"), None);
        assert_eq!(normalize_msg_id("  "), None);
    }

    const RELATED: &str = "Message-ID: <m1@example.com>\r\n\
In-Reply-To: <p2@example.com>\r\n\
References: <root@example.com> <p1@example.com>\r\n\
\x20<p2@example.com>\r\n\
Reply-To: List <list@example.com>\r\n\
From: Alice <alice@example.com>\r\n\
To: me@example.com\r\n\
Subject: Re: Pictures\r\n\
Date: Thu, 26 Nov 2026 14:03:00 +0100\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"outer\"\r\n\
\r\n\
--outer\r\n\
Content-Type: multipart/related; boundary=\"rel\"\r\n\
\r\n\
--rel\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>Look <img src=\"cid:ii_abc123\"></p>\r\n\
--rel\r\n\
Content-Type: image/png; name=\"image.png\"\r\n\
Content-Disposition: inline; filename=\"image.png\"\r\n\
Content-ID: <ii_abc123>\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
aW5saW5lLWJ5dGVz\r\n\
--rel--\r\n\
--outer\r\n\
Content-Type: image/png; name=\"image.png\"\r\n\
Content-Disposition: attachment; filename=\"image.png\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
YXR0YWNoZWQtYnl0ZXM=\r\n\
--outer--\r\n";

    #[test]
    fn parses_threading_headers_reply_to_and_parts() {
        let parsed = parse_rfc822(
            RELATED.as_bytes(),
            "acc",
            FolderRole::Inbox,
            "INBOX",
            7,
            true,
            false,
        );
        assert_eq!(parsed.message_id.as_deref(), Some("m1@example.com"));
        assert_eq!(parsed.in_reply_to.as_deref(), Some("p2@example.com"));
        assert_eq!(
            parsed.references,
            vec!["root@example.com", "p1@example.com", "p2@example.com"]
        );
        assert_eq!(parsed.reply_to.len(), 1);
        assert_eq!(parsed.reply_to[0].email, "list@example.com");
        // 14:03 +01:00 is 13:03 UTC.
        assert_eq!(parsed.sort_epoch, 1_795_698_180);

        assert_eq!(parsed.attachments.len(), 2);
        let inline = &parsed.attachments[0];
        assert_eq!(inline.meta.filename, "image.png");
        assert_eq!(inline.meta.content_id.as_deref(), Some("ii_abc123"));
        assert!(inline.meta.inline);
        assert_eq!(inline.bytes, b"inline-bytes");
        let attached = &parsed.attachments[1];
        assert_eq!(attached.meta.filename, "image.png");
        assert_eq!(attached.meta.content_id, None);
        assert!(!attached.meta.inline);
        assert_eq!(attached.bytes, b"attached-bytes");
    }
}
