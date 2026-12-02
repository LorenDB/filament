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
