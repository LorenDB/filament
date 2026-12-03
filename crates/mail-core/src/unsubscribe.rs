//! Unsubscribing from mailing lists and newsletters: the `List-Unsubscribe`
//! header (RFC 2369) with its one-click form (RFC 8058), choosing how to
//! unsubscribe, and the one-click request itself.
//!
//! Nothing here contacts anyone by itself. The app calls [`one_click_post`]
//! only after the person confirmed, and sends a `mailto:` method through the
//! normal send path.

use crate::storage::MailDb;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Duration;

/// Longest URI kept; real unsubscribe links carry a token, not a document.
const MAX_URI_BYTES: usize = 2048;
/// A list that offers more ways than this is not one to trust with them.
const MAX_URIS: usize = 8;
/// The body of a one-click request (RFC 8058, section 3.1).
const ONE_CLICK_BODY: &str = "List-Unsubscribe=One-Click";
const USER_AGENT: &str = "FilamentMail";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_REDIRECTS: u32 = 3;

/// What a message's headers offer for leaving its list, kept with the message.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ListUnsubscribe {
    /// The `https:`, `http:` and `mailto:` URIs of `List-Unsubscribe`, in the
    /// sender's order. Other schemes are dropped when parsing.
    pub uris: Vec<String>,
    /// `List-Unsubscribe-Post: List-Unsubscribe=One-Click` was present.
    pub one_click: bool,
    /// The list's description from `List-Id`, when it has one.
    pub list_name: Option<String>,
}

/// How to unsubscribe, best first: a request Filament makes itself, an email
/// it sends, a page the person finishes in the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsubscribeMethod {
    /// `POST` to an `https:` URL with no further interaction (RFC 8058).
    OneClick { url: String },
    /// An email to the list's address.
    Mail(MailtoTarget),
    /// An `https:` page to open in the browser.
    Web { url: String },
}

/// A `mailto:` URI taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailtoTarget {
    pub to: String,
    pub subject: Option<String>,
    pub body: Option<String>,
}

impl ListUnsubscribe {
    /// Builds what a message offers from its header values: `List-Unsubscribe`,
    /// `List-Unsubscribe-Post` and the description in `List-Id`. `None` when
    /// the message offers no usable address.
    pub fn from_headers(
        unsubscribe: Option<&str>,
        post: Option<&str>,
        list_name: Option<&str>,
    ) -> Option<Self> {
        let mut uris = parse_uri_list(unsubscribe?);
        uris.truncate(MAX_URIS);
        if uris.is_empty() {
            return None;
        }
        let one_click = post.is_some_and(is_one_click_post);
        let list_name = list_name
            .map(|n| n.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|n| !n.is_empty() && n.chars().count() <= 120);
        Some(Self {
            uris,
            one_click,
            list_name,
        })
    }

    /// The best way to unsubscribe, or `None` when only ways Filament won't
    /// use are offered.
    ///
    /// `http:` links are never used: following one would send the address-bearing
    /// token in clear text for anyone on the network to read or replay, and a
    /// list that cares enough to offer one-click offers `https:`.
    pub fn method(&self) -> Option<UnsubscribeMethod> {
        let https = self.uris.iter().find(|u| scheme_of(u) == Some("https"));
        if self.one_click
            && let Some(url) = https
        {
            return Some(UnsubscribeMethod::OneClick { url: url.clone() });
        }
        if let Some(target) = self.uris.iter().find_map(|u| parse_mailto(u)) {
            return Some(UnsubscribeMethod::Mail(target));
        }
        https.map(|url| UnsubscribeMethod::Web { url: url.clone() })
    }
}

/// Whether a `List-Unsubscribe-Post` value asks for the one-click form.
pub fn is_one_click_post(value: &str) -> bool {
    value
        .split_whitespace()
        .collect::<String>()
        .eq_ignore_ascii_case(ONE_CLICK_BODY)
}

/// The lowercase scheme of a URI.
fn scheme_of(uri: &str) -> Option<&'static str> {
    let (scheme, _) = uri.split_once(':')?;
    ["https", "http", "mailto"]
        .into_iter()
        .find(|s| scheme.eq_ignore_ascii_case(s))
}

/// The URIs of a `List-Unsubscribe` value: `<uri>` items separated by commas,
/// possibly folded over several lines or with comments between them. A value
/// without any angle brackets is read as a plain comma-separated list, which
/// some senders write. Only usable schemes are kept, and a URI that is too
/// long or holds control characters is dropped.
pub fn parse_uri_list(value: &str) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    if value.contains('<') {
        let mut rest = value;
        while let Some(start) = rest.find('<') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('>') else { break };
            candidates.push(after[..end].to_string());
            rest = &after[end + 1..];
        }
    } else {
        candidates.extend(value.split(',').map(str::to_string));
    }
    let mut uris: Vec<String> = Vec::new();
    for candidate in candidates {
        // A fold may fall inside a long URI: drop whitespace altogether.
        let uri: String = candidate.split_whitespace().collect();
        if uri.is_empty() || uri.len() > MAX_URI_BYTES || uri.chars().any(char::is_control) {
            continue;
        }
        if scheme_of(&uri).is_none() || uris.contains(&uri) {
            continue;
        }
        uris.push(uri);
    }
    uris
}

/// The address and the optional subject and body of a `mailto:` URI. `None`
/// when it is not a `mailto:` URI or has no plausible address.
pub fn parse_mailto(uri: &str) -> Option<MailtoTarget> {
    let (scheme, rest) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("mailto") {
        return None;
    }
    let (addresses, query) = rest.split_once('?').unwrap_or((rest, ""));
    let to = percent_decode(addresses)?
        .split(',')
        .map(str::trim)
        .find(|a| !a.is_empty())?
        .to_string();
    if !plausible_address(&to) {
        return None;
    }
    let (mut subject, mut body) = (None, None);
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let Some(value) = percent_decode(value) else {
            continue;
        };
        if key.eq_ignore_ascii_case("subject") && subject.is_none() {
            // A header value is one line.
            let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
            subject = Some(line.chars().take(200).collect::<String>()).filter(|s| !s.is_empty());
        } else if key.eq_ignore_ascii_case("body") && body.is_none() {
            body =
                Some(value.chars().take(1000).collect::<String>()).filter(|s| !s.trim().is_empty());
        }
    }
    Some(MailtoTarget { to, subject, body })
}

fn plausible_address(addr: &str) -> bool {
    let Some((local, domain)) = addr.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.contains('@')
        && addr.len() <= 254
        && !addr
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "<>\"(),;:\\".contains(c))
}

/// `%XX` escapes decoded (and `+` left alone, as in a URI path); `None` when the
/// result is not UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The host a URI points at, for telling the person where a request goes.
pub fn uri_host(uri: &str) -> Option<String> {
    let parsed: ureq::http::Uri = uri.parse().ok()?;
    parsed.host().map(|h| h.to_ascii_lowercase())
}

/// Asks the list to unsubscribe this address with a one-click `POST`
/// (RFC 8058). Blocking: run it off the UI thread.
///
/// Only `https:` is used, also for redirects. The request carries no cookies,
/// no referrer and a user agent that says nothing about the person.
pub fn one_click_post(url: &str) -> Result<(), String> {
    post_one_click(url, true)
}

fn post_one_click(url: &str, https_only: bool) -> Result<(), String> {
    if https_only && scheme_of(url) != Some("https") {
        return Err("the unsubscribe address is not a secure (https) one".to_string());
    }
    let host = uri_host(url).ok_or("the unsubscribe address is not valid")?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(https_only)
        .max_redirects(MAX_REDIRECTS)
        .user_agent(USER_AGENT)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into();
    match agent
        .post(url)
        .content_type("application/x-www-form-urlencoded")
        .send(ONE_CLICK_BODY)
    {
        Ok(response) if response.status().is_success() => Ok(()),
        Ok(response) => Err(format!(
            "{host} did not accept the request (it answered {})",
            response.status().as_u16()
        )),
        Err(ureq::Error::Timeout(_)) => Err(format!("{host} took too long to answer")),
        Err(ureq::Error::TooManyRedirects) => {
            Err(format!("{host} sent the request around in circles"))
        }
        Err(ureq::Error::HostNotFound | ureq::Error::Io(_) | ureq::Error::ConnectionFailed) => {
            Err(format!("could not reach {host}"))
        }
        Err(err) => Err(format!("could not ask {host}: {err}")),
    }
}

impl MailDb {
    /// Senders (account id, lowercase address) the person has unsubscribed from.
    pub fn unsubscribed_senders(&self) -> anyhow::Result<HashSet<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT account_id, email FROM unsubscribed_senders")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Remembers that `email` was unsubscribed from for `account_id`.
    pub fn mark_unsubscribed(&self, account_id: &str, email: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO unsubscribed_senders (account_id, email, epoch)
             VALUES (?1, ?2, ?3)",
            params![
                account_id,
                email.to_ascii_lowercase(),
                crate::storage::now_epoch_secs()
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn uris(value: &str) -> Vec<String> {
        parse_uri_list(value)
    }

    #[test]
    fn parses_several_uris_in_order() {
        assert_eq!(
            uris("<mailto:unsub@list.example?subject=unsubscribe>, <https://list.example/u/abc>"),
            [
                "mailto:unsub@list.example?subject=unsubscribe",
                "https://list.example/u/abc"
            ]
        );
    }

    #[test]
    fn folding_and_comments_are_ignored() {
        let folded = "<mailto:unsub@list.example>\r\n\t, (second choice)\r\n <https://list.example/u/\r\n abc123>";
        assert_eq!(
            uris(folded),
            ["mailto:unsub@list.example", "https://list.example/u/abc123"]
        );
    }

    #[test]
    fn unusable_schemes_and_garbage_are_dropped() {
        assert!(uris("").is_empty());
        assert!(uris("<>").is_empty());
        assert!(
            uris("<javascript:alert(1)>, <ftp://x.example/u>, <file:///etc/passwd>").is_empty()
        );
        assert!(uris("hello world").is_empty());
        assert!(uris("<https://list.example/u").is_empty(), "unterminated");
        assert!(
            uris("<https://list.example/\u{0}x>").is_empty(),
            "control character"
        );
        let long = format!("<https://list.example/{}>", "a".repeat(MAX_URI_BYTES));
        assert!(uris(&long).is_empty());
        assert_eq!(
            uris("<https://a.example/u>, <https://a.example/u>"),
            ["https://a.example/u"]
        );
    }

    #[test]
    fn a_list_without_brackets_is_read_as_plain_uris() {
        assert_eq!(
            uris("https://list.example/u?x=1, mailto:u@list.example"),
            ["https://list.example/u?x=1", "mailto:u@list.example"]
        );
    }

    #[test]
    fn mailto_takes_address_subject_and_body() {
        let t = parse_mailto(
            "mailto:unsub@list.example?subject=Unsubscribe%20me&body=Please%0Aremove%20me",
        )
        .unwrap();
        assert_eq!(t.to, "unsub@list.example");
        assert_eq!(t.subject.as_deref(), Some("Unsubscribe me"));
        assert_eq!(t.body.as_deref(), Some("Please\nremove me"));

        let plain = parse_mailto("MAILTO:leave@list.example").unwrap();
        assert_eq!(plain.to, "leave@list.example");
        assert_eq!((plain.subject, plain.body), (None, None));

        // Only the first address is used; unknown parameters (cc, bcc) are not.
        let many =
            parse_mailto("mailto:a@x.example,b@x.example?cc=c@x.example&subject=hi").unwrap();
        assert_eq!(many.to, "a@x.example");
        assert_eq!(many.subject.as_deref(), Some("hi"));
    }

    #[test]
    fn mailto_cannot_inject_headers_or_use_a_bad_address() {
        let t =
            parse_mailto("mailto:u@list.example?subject=hi%0D%0ABcc:%20evil@x.example").unwrap();
        assert_eq!(t.subject.as_deref(), Some("hi Bcc: evil@x.example"));
        assert!(parse_mailto("mailto:").is_none());
        assert!(parse_mailto("mailto:nobody").is_none());
        assert!(parse_mailto("mailto:a%0D%0ABcc:b@x.example").is_none());
        assert!(parse_mailto("mailto:a b@x.example").is_none());
        assert!(parse_mailto("https://list.example").is_none());
    }

    #[test]
    fn one_click_needs_the_post_header() {
        assert!(is_one_click_post("List-Unsubscribe=One-Click"));
        assert!(is_one_click_post("  list-unsubscribe=one-click \r\n"));
        assert!(!is_one_click_post("List-Unsubscribe=Yes"));
        assert!(!is_one_click_post(""));
    }

    fn info(unsub: &str, post: Option<&str>) -> Option<ListUnsubscribe> {
        ListUnsubscribe::from_headers(Some(unsub), post, None)
    }

    #[test]
    fn one_click_beats_mailto_beats_a_link() {
        let both = "<mailto:u@list.example>, <https://list.example/u/1>";
        assert_eq!(
            info(both, Some("List-Unsubscribe=One-Click"))
                .unwrap()
                .method(),
            Some(UnsubscribeMethod::OneClick {
                url: "https://list.example/u/1".into()
            })
        );
        // Without the Post header the https URI is only a page to open.
        assert_eq!(
            info(both, None).unwrap().method(),
            Some(UnsubscribeMethod::Mail(MailtoTarget {
                to: "u@list.example".into(),
                subject: None,
                body: None
            }))
        );
        assert_eq!(
            info("<https://list.example/u/1>", None).unwrap().method(),
            Some(UnsubscribeMethod::Web {
                url: "https://list.example/u/1".into()
            })
        );
    }

    #[test]
    fn one_click_never_posts_to_http_or_mailto() {
        let post = Some("List-Unsubscribe=One-Click");
        // An http URI is not used at all, even with the Post header.
        assert_eq!(
            info("<http://list.example/u/1>", post).unwrap().method(),
            None
        );
        // The Post header with only a mailto: URI is a plain mailto method.
        assert!(matches!(
            info("<mailto:u@list.example>", post).unwrap().method(),
            Some(UnsubscribeMethod::Mail(_))
        ));
        // An http URI beside an https one: the https one is used.
        assert_eq!(
            info(
                "<http://list.example/u/1>, <https://list.example/u/1>",
                post
            )
            .unwrap()
            .method(),
            Some(UnsubscribeMethod::OneClick {
                url: "https://list.example/u/1".into()
            })
        );
    }

    #[test]
    fn a_message_without_usable_uris_offers_nothing() {
        assert!(
            ListUnsubscribe::from_headers(None, Some("List-Unsubscribe=One-Click"), None).is_none()
        );
        assert!(info("garbage", None).is_none());
        assert!(info("<javascript:x>", None).is_none());
    }

    #[test]
    fn list_name_is_tidied() {
        let i = ListUnsubscribe::from_headers(
            Some("<https://l.example/u>"),
            None,
            Some("  Harbor   Weekly "),
        )
        .unwrap();
        assert_eq!(i.list_name.as_deref(), Some("Harbor Weekly"));
        let blank =
            ListUnsubscribe::from_headers(Some("<https://l.example/u>"), None, Some("  ")).unwrap();
        assert_eq!(blank.list_name, None);
    }

    #[test]
    fn host_of_a_uri() {
        assert_eq!(
            uri_host("https://News.Example.com:8443/u?x=1").as_deref(),
            Some("news.example.com")
        );
        assert_eq!(uri_host("not a uri"), None);
    }

    #[test]
    fn headers_are_read_from_a_parsed_message() {
        use crate::{FolderRole, mime::parse_rfc822};
        let raw = "From: Harbor Weekly <news@harbor.example>\r\n\
            To: me@example.com\r\n\
            Subject: Issue 12\r\n\
            List-Id: Harbor Weekly <harbor.list.example>\r\n\
            List-Unsubscribe: <mailto:unsub@harbor.example?subject=unsubscribe>,\r\n \
            <https://harbor.example/u/abc>\r\n\
            List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\
            Date: 01 Nov 2026 10:00:00 +0000\r\n\r\nhello\r\n";
        let p = parse_rfc822(
            raw.as_bytes(),
            "a",
            FolderRole::Inbox,
            "INBOX",
            1,
            true,
            false,
        );
        let u = p.unsubscribe.expect("unsubscribe info");
        assert_eq!(u.uris.len(), 2);
        assert!(u.one_click);
        assert_eq!(u.list_name.as_deref(), Some("Harbor Weekly"));
        assert!(matches!(
            u.method(),
            Some(UnsubscribeMethod::OneClick { .. })
        ));

        // An RFC 2047 encoded header is decoded before it is read.
        let enc = raw.replace(
            "<https://harbor.example/u/abc>",
            "=?utf-8?q?<https://harbor.example/u/enc>?=",
        );
        let p = parse_rfc822(
            enc.as_bytes(),
            "a",
            FolderRole::Inbox,
            "INBOX",
            1,
            true,
            false,
        );
        let u = p.unsubscribe.expect("unsubscribe info");
        assert!(
            u.uris.contains(&"https://harbor.example/u/enc".to_string()),
            "{:?}",
            u.uris
        );

        let none = raw.replace("List-Unsubscribe", "X-Other");
        let p = parse_rfc822(
            none.as_bytes(),
            "a",
            FolderRole::Inbox,
            "INBOX",
            1,
            true,
            false,
        );
        assert!(p.unsubscribe.is_none());
    }

    /// A one-request HTTP server on loopback: answers with `status`, hands back
    /// the request it read (head and body).
    fn serve_once(status: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if body.len() >= len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let reply =
                format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            stream.write_all(reply.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf).into_owned()
        });
        (format!("http://127.0.0.1:{port}/unsub/abc?t=1"), handle)
    }

    #[test]
    fn the_request_is_a_plain_one_click_post() {
        let (url, server) = serve_once("200 OK");
        post_one_click(&url, false).expect("accepted");
        let request = server.join().unwrap();
        let lower = request.to_ascii_lowercase();
        assert!(
            request.starts_with("POST /unsub/abc?t=1 HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(
            lower.contains("content-type: application/x-www-form-urlencoded"),
            "{request}"
        );
        assert!(
            request.ends_with("\r\n\r\nList-Unsubscribe=One-Click"),
            "{request}"
        );
        assert!(lower.contains("user-agent: filamentmail\r\n"), "{request}");
        assert!(!lower.contains("cookie"), "{request}");
        assert!(!lower.contains("referer"), "{request}");
        assert!(!lower.contains("authorization"), "{request}");
    }

    #[test]
    fn a_refused_request_is_reported_in_plain_words() {
        let (url, server) = serve_once("404 Not Found");
        let err = post_one_click(&url, false).unwrap_err();
        server.join().unwrap();
        assert_eq!(
            err,
            "127.0.0.1 did not accept the request (it answered 404)"
        );
    }

    #[test]
    fn plain_http_is_never_contacted() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let err = one_click_post(&format!("http://127.0.0.1:{port}/u")).unwrap_err();
        assert!(err.contains("not a secure"), "{err}");
        assert!(listener.accept().is_err(), "nothing connected");
    }

    #[test]
    fn an_unreachable_host_is_reported() {
        // A port nothing listens on.
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let err = post_one_click(&format!("http://127.0.0.1:{port}/u"), false).unwrap_err();
        assert_eq!(err, "could not reach 127.0.0.1");
    }
}
