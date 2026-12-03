//! Pure helpers for links clicked in message bodies and files opened from attachments.

use std::path::PathBuf;

/// Fields of a `mailto:` URL (RFC 6068), percent-decoded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct MailtoLink {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
}

/// Decodes `%XX` escapes as UTF-8 (lossily). Malformed escapes are kept verbatim, and `+`
/// stays a plus sign: in `mailto:` it is a literal character, not a space.
pub(super) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push(hi << 4 | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn split_addresses(raw: &str) -> impl Iterator<Item = String> + '_ {
    raw.split(',')
        .map(|a| percent_decode(a).trim().to_string())
        .filter(|a| !a.is_empty())
}

/// Parses `mailto:a@x,b@y?cc=c@z&subject=Hi&body=...`. The address list before `?` and any
/// `to=` fields both count as recipients. Returns `None` for anything that isn't `mailto:`.
pub(super) fn parse_mailto(url: &str) -> Option<MailtoLink> {
    let url = url.trim();
    let scheme_len = "mailto:".len();
    if url.len() < scheme_len || !url[..scheme_len].eq_ignore_ascii_case("mailto:") {
        return None;
    }
    let rest = &url[scheme_len..];
    let rest = rest.split('#').next().unwrap_or(rest);
    let (addrs, query) = rest.split_once('?').unwrap_or((rest, ""));

    let mut link = MailtoLink {
        to: split_addresses(addrs).collect(),
        ..MailtoLink::default()
    };
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match percent_decode(key).to_ascii_lowercase().as_str() {
            "to" => link.to.extend(split_addresses(value)),
            "cc" => link.cc.extend(split_addresses(value)),
            "bcc" => link.bcc.extend(split_addresses(value)),
            "subject" => link.subject = percent_decode(value),
            "body" => link.body = percent_decode(value).replace("\r\n", "\n"),
            _ => {}
        }
    }
    Some(link)
}

/// The web or mail address in `text` that the byte offset `index` falls on, as a
/// link: `https://…`/`http://…` as written, `www.…` with `https://` in front, and
/// `mailto:…` or a bare `name@host.tld` as `mailto:`. Brackets, quotes and the
/// sentence's punctuation around it are not part of it.
pub(super) fn url_at(text: &str, index: usize) -> Option<String> {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    let is_break = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`');
    let start = text[..index]
        .char_indices()
        .rev()
        .find(|&(_, c)| is_break(c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[index..]
        .char_indices()
        .find(|&(_, c)| is_break(c))
        .map_or(text.len(), |(i, _)| index + i);
    if start >= end {
        return None;
    }
    let mut word = text[start..end].trim_start_matches(['(', '[', '{', '\'']);
    // Sentence punctuation after an address, and a closing bracket without its
    // opening one (`(see https://x.y/a)`), are not part of it.
    loop {
        let trimmed = word.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
        let trimmed = match trimmed.chars().last() {
            Some(close @ (')' | ']' | '}')) => {
                let open = match close {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if trimmed.matches(open).count() < trimmed.matches(close).count() {
                    &trimmed[..trimmed.len() - 1]
                } else {
                    trimmed
                }
            }
            _ => trimmed,
        };
        if trimmed.len() == word.len() {
            break;
        }
        word = trimmed;
    }
    let lower = word.to_ascii_lowercase();
    let has_host = |rest: &str| {
        rest.split(['/', '?', '#'])
            .next()
            .is_some_and(|h| h.contains('.'))
    };
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or(lower.strip_prefix("http://"))
    {
        return has_host(rest).then(|| word.to_string());
    }
    if lower.starts_with("www.") && has_host(&lower) {
        return Some(format!("https://{word}"));
    }
    if lower.starts_with("mailto:") {
        return (word.len() > "mailto:".len()).then(|| word.to_string());
    }
    let (user, host) = word.split_once('@')?;
    let valid_host = host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'));
    (!user.is_empty() && !user.contains(['/', ':']) && valid_host).then(|| format!("mailto:{word}"))
}

/// `text` cut to at most `max_chars` characters by taking out its middle, where
/// an address says least: the start (scheme and host) and the end (the page)
/// stay, joined by an ellipsis.
pub(super) fn middle_truncate(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let keep = max_chars - 1;
    // Three fifths before the ellipsis, two after.
    let head = (keep * 3).div_ceil(5);
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start}\u{2026}{end}")
}

/// Turns an attachment's (untrusted) file name into a single safe path component.
pub(super) fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let clean: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ' | '(' | ')') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim().trim_start_matches('.').to_string();
    if clean.is_empty() {
        "attachment.bin".to_string()
    } else {
        clean
    }
}

/// Per-message cache directory for attachments opened with the desktop's default app.
pub(super) fn attachment_cache_dir(message_id: &str) -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("filamentmail")
        .join("attachments")
        .join(safe_file_name(message_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_escapes_as_utf8() {
        assert_eq!(percent_decode("Hello%20W%C3%B6rld"), "Hello Wörld");
        assert_eq!(percent_decode("a+b"), "a+b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(percent_decode("%41%42"), "AB");
    }

    #[test]
    fn parses_address_and_header_fields() {
        let link = parse_mailto(
            "mailto:alice@example.com,%20bob@example.com?cc=carol@example.com&Subject=Hi%20there&body=Line%201%0D%0ALine%202&to=dave@example.com",
        )
        .expect("mailto");
        assert_eq!(
            link.to,
            vec!["alice@example.com", "bob@example.com", "dave@example.com"]
        );
        assert_eq!(link.cc, vec!["carol@example.com"]);
        assert!(link.bcc.is_empty());
        assert_eq!(link.subject, "Hi there");
        assert_eq!(link.body, "Line 1\nLine 2");
    }

    #[test]
    fn mailto_without_address_or_query() {
        let link = parse_mailto("MAILTO:?subject=Feedback").expect("mailto");
        assert!(link.to.is_empty());
        assert_eq!(link.subject, "Feedback");

        let bare = parse_mailto("mailto:x@example.com").expect("mailto");
        assert_eq!(bare.to, vec!["x@example.com"]);
        assert_eq!(bare.subject, "");
    }

    #[test]
    fn rejects_other_schemes() {
        assert_eq!(parse_mailto("https://example.com"), None);
        assert_eq!(parse_mailto("mail"), None);
    }

    #[test]
    fn finds_the_address_under_a_press() {
        let text = "See https://example.com/a/b?c=1. Or (www.rust-lang.org), or write to ada@lovelace.dev!";
        let at = |needle: &str| text.find(needle).unwrap();
        assert_eq!(
            url_at(text, at("example")).as_deref(),
            Some("https://example.com/a/b?c=1")
        );
        assert_eq!(
            url_at(text, at("https")).as_deref(),
            Some("https://example.com/a/b?c=1")
        );
        assert_eq!(
            url_at(text, at("rust-lang")).as_deref(),
            Some("https://www.rust-lang.org")
        );
        assert_eq!(
            url_at(text, at("lovelace")).as_deref(),
            Some("mailto:ada@lovelace.dev")
        );
        assert_eq!(url_at(text, at("See")), None);
        assert_eq!(url_at(text, at("write")), None);
        assert_eq!(url_at("hello ", 6), None);
        assert_eq!(url_at("", 0), None);
        // Brackets that belong to the address stay; quotes and angle brackets go.
        assert_eq!(
            url_at("<https://en.wikipedia.org/wiki/Rust_(language)>", 3).as_deref(),
            Some("https://en.wikipedia.org/wiki/Rust_(language)")
        );
        assert_eq!(
            url_at("\"mailto:x@y.z\"", 2).as_deref(),
            Some("mailto:x@y.z")
        );
        // Not addresses: no host, a path, a handle.
        assert_eq!(url_at("https://", 2), None);
        assert_eq!(url_at("a/b@c.d", 1), None);
        assert_eq!(url_at("@someone", 1), None);
        assert_eq!(url_at("x@localhost", 1), None);
        // An offset inside a character still finds the word.
        assert_eq!(url_at("é https://ö.de", 1), None);
        assert_eq!(
            url_at("é https://ö.de", 13).as_deref(),
            Some("https://ö.de")
        );
    }

    #[test]
    fn long_addresses_lose_their_middle() {
        assert_eq!(middle_truncate("https://a.b/c", 40), "https://a.b/c");
        let url = "https://example.com/some/very/long/path/to/a/page.html";
        let short = middle_truncate(url, 24);
        assert_eq!(short.chars().count(), 24);
        assert_eq!(short, "https://exampl\u{2026}page.html");
        assert!(short.ends_with("page.html"));
        assert_eq!(middle_truncate("abcdef", 2), "a\u{2026}");
        assert_eq!(middle_truncate("abcdef", 0), "");
        assert_eq!(middle_truncate("ääääää", 4), "ää\u{2026}ä");
    }

    #[test]
    fn file_names_stay_inside_their_directory() {
        assert_eq!(safe_file_name("report.pdf"), "report.pdf");
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name(".."), "attachment.bin");
        assert_eq!(safe_file_name("..\\evil.exe"), "evil.exe");
        assert_eq!(safe_file_name(".bashrc"), "bashrc");
        assert_eq!(safe_file_name("a/b:c?.txt"), "b_c_.txt");
        assert_eq!(safe_file_name(""), "attachment.bin");
    }
}
