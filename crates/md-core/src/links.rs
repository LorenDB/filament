//! Finding the links in a document and working out what they point at, for
//! opening one with a click. Built on the inline analysis in
//! [`crate::syntax`], so a link in a code span or code block is not a link
//! here either.

use crate::syntax::{AnalyzedDocument, AnalyzedLine, OutlineItem};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// A link in the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The whole link in the document: `[label](url)` with its brackets, or
    /// the bare URL.
    pub range: Range<usize>,
    /// What it points at, as written: the URL without `<>` and without a
    /// title.
    pub target: String,
}

/// What a link's target is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// Something for the platform to open: `https://…`, `mailto:…`, and the
    /// like.
    Url(String),
    /// A local file, resolved against the document's folder. `markdown` says
    /// whether it is a Markdown document, which Edit opens itself.
    Path { path: PathBuf, markdown: bool },
    /// A heading in the same document (`#some-heading`), without the `#`.
    Anchor(String),
}

/// The links on `line`, in order. `text` is the whole document.
pub fn links_in_line(text: &str, line: &AnalyzedLine) -> Vec<Link> {
    let Some(line_text) = text.get(line.byte_range.clone()) else {
        return Vec::new();
    };
    let base = line.byte_range.start;
    let spans = &line.spans;
    let span_text = |k: usize| line_text.get(spans[k].range.clone()).unwrap_or("");
    let is_syntax = |k: usize| spans[k].style.syntax && !spans[k].style.code;

    let mut links = Vec::new();
    let mut k = 0;
    while k < spans.len() {
        let t = span_text(k);
        if is_syntax(k) && t == "[" {
            // `[` label? `](` url? `)`, as the analysis lays them out.
            let mut j = k + 1;
            if j < spans.len() && spans[j].style.link_label {
                j += 1;
            }
            if j < spans.len() && is_syntax(j) && span_text(j) == "](" {
                j += 1;
                let mut url = "";
                if j < spans.len() && spans[j].style.link_url {
                    url = span_text(j);
                    j += 1;
                }
                if j < spans.len() && is_syntax(j) && span_text(j) == ")" {
                    if let Some(target) = destination(url) {
                        links.push(Link {
                            range: base + spans[k].range.start..base + spans[j].range.end,
                            target,
                        });
                    }
                    k = j + 1;
                    continue;
                }
            }
        } else if spans[k].style.link_label
            && !spans[k].style.syntax
            && (t.starts_with("http://") || t.starts_with("https://"))
        {
            links.push(Link {
                range: base + spans[k].range.start..base + spans[k].range.end,
                target: t.to_string(),
            });
        }
        k += 1;
    }
    links
}

/// The link at byte `offset` of `text` (a click, or the caret), if any. The
/// link's first byte and the position just after its last both count.
pub fn link_at(doc: &AnalyzedDocument, text: &str, offset: usize) -> Option<Link> {
    let idx = doc.lines.partition_point(|l| l.byte_range.end < offset);
    let line = doc.lines.get(idx)?;
    if line.byte_range.start > offset {
        return None;
    }
    links_in_line(text, line)
        .into_iter()
        .find(|l| l.range.start <= offset && offset <= l.range.end)
}

/// The destination written in `(...)` after a link label: `<url>` or `url`,
/// either followed by an optional title, with backslash escapes resolved.
fn destination(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let dest = if let Some(rest) = raw.strip_prefix('<') {
        rest.split('>').next().unwrap_or(rest)
    } else {
        raw.split(char::is_whitespace).next().unwrap_or(raw)
    };
    let mut out = String::with_capacity(dest.len());
    let mut chars = dest.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&next) = chars.peek()
            && next.is_ascii_punctuation()
        {
            out.push(next);
            chars.next();
        } else {
            out.push(c);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Whether `target` starts with a URL scheme (`https:`, `mailto:`, …).
fn has_scheme(target: &str) -> bool {
    let Some(colon) = target.find(':') else {
        return false;
    };
    let scheme = &target[..colon];
    // Two or more characters, so `C:` is not one.
    scheme.len() >= 2
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdown"))
}

/// What a link's `target` points at. A relative path is resolved against
/// `base_dir`, the folder of the document holding the link; without one (an
/// unsaved document) it cannot be, and there is nothing to open.
pub fn classify_target(target: &str, base_dir: Option<&Path>) -> Option<LinkTarget> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    if let Some(anchor) = target.strip_prefix('#') {
        let anchor = percent_decode(anchor);
        return (!anchor.is_empty()).then_some(LinkTarget::Anchor(anchor));
    }
    if let Some(rest) = target.strip_prefix("file://") {
        // `file:///path` or `file://localhost/path`.
        let path = rest.strip_prefix("localhost").unwrap_or(rest);
        if !path.starts_with('/') {
            return None;
        }
        return local_path(path, None);
    }
    if has_scheme(target) {
        return Some(LinkTarget::Url(target.to_string()));
    }
    if target.starts_with("www.") {
        return Some(LinkTarget::Url(format!("https://{target}")));
    }
    local_path(target, base_dir)
}

fn local_path(target: &str, base_dir: Option<&Path>) -> Option<LinkTarget> {
    // The fragment and query are not part of the file name.
    let end = target.find(['#', '?']).unwrap_or(target.len());
    let decoded = percent_decode(&target[..end]);
    if decoded.is_empty() {
        return None;
    }
    let path = if decoded.starts_with('/') {
        PathBuf::from(decoded)
    } else {
        base_dir?.join(decoded)
    };
    let path = lexical_normalize(&path);
    let markdown = is_markdown_path(&path);
    Some(LinkTarget::Path { path, markdown })
}

/// `path` without `.` and `..` components, without touching the disk.
fn lexical_normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A `file://` URI for `path`, for handing a local file to the platform.
pub fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'~' | b'-') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The GitHub-style anchor for a heading: lowercase, spaces as hyphens,
/// punctuation other than `-` and `_` dropped.
pub fn heading_slug(title: &str) -> String {
    title
        .trim()
        .chars()
        .filter_map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                Some(c.to_lowercase().collect::<String>())
            } else if c.is_whitespace() {
                Some("-".to_string())
            } else {
                None
            }
        })
        .collect()
}

/// The byte offset of the heading that `anchor` names: `intro`, or `intro-1`
/// for the second heading with that slug.
pub fn anchor_offset(outline: &[OutlineItem], anchor: &str) -> Option<usize> {
    let want = anchor.to_lowercase();
    let mut seen: Vec<(String, usize)> = Vec::new();
    for item in outline {
        let slug = heading_slug(&item.title);
        let count = match seen.iter_mut().find(|(s, _)| *s == slug) {
            Some((_, n)) => {
                *n += 1;
                *n
            }
            None => {
                seen.push((slug.clone(), 0));
                0
            }
        };
        let full = if count == 0 {
            slug
        } else {
            format!("{slug}-{count}")
        };
        if full == want {
            return Some(item.byte_offset);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::analyze_document;

    fn links(text: &str) -> Vec<(String, String)> {
        let doc = analyze_document(text);
        doc.lines
            .iter()
            .flat_map(|l| links_in_line(text, l))
            .map(|l| (text[l.range].to_string(), l.target))
            .collect()
    }

    fn at(text: &str, needle: &str, nth_byte: usize) -> Option<Link> {
        let doc = analyze_document(text);
        let start = text.find(needle).unwrap();
        link_at(&doc, text, start + nth_byte)
    }

    #[test]
    fn finds_markdown_links() {
        assert_eq!(
            links("See [the docs](https://example.com/docs) now."),
            [(
                "[the docs](https://example.com/docs)".to_string(),
                "https://example.com/docs".to_string()
            )]
        );
        // Empty label, parentheses in the URL, a title, angle brackets.
        assert_eq!(links("[](a.md)")[0].1, "a.md");
        assert_eq!(
            links("[r](https://en.wikipedia.org/wiki/Rust_(language))")[0].1,
            "https://en.wikipedia.org/wiki/Rust_(language)"
        );
        assert_eq!(
            links("[t](https://e.com \"A title\")")[0].1,
            "https://e.com"
        );
        assert_eq!(links("[a](<my file.md>)")[0].1, "my file.md");
        // Two on a line, inside emphasis, in a heading, a list and a quote.
        assert_eq!(links("[a](x) and **[b](y)**").len(), 2);
        assert_eq!(links("# Title [a](x)").len(), 1);
        assert_eq!(links("- item [a](x)").len(), 1);
        assert_eq!(links("> quote [a](x)").len(), 1);
        assert_eq!(links("| a | [b](y) |\n| - | - |").len(), 1);
    }

    #[test]
    fn finds_bare_urls_and_autolinks() {
        assert_eq!(
            links("Go to https://example.com/a?b=1."),
            [(
                "https://example.com/a?b=1".to_string(),
                "https://example.com/a?b=1".to_string()
            )]
        );
        let auto = links("Mail <https://example.com/x> soon");
        assert_eq!(auto.len(), 1);
        assert_eq!(auto[0].1, "https://example.com/x");
        // The `<` and `>` are not part of the link.
        assert_eq!(auto[0].0, "https://example.com/x");
    }

    #[test]
    fn a_url_as_a_label_is_one_link_to_its_destination() {
        let found = links("[https://a.com](https://b.com)");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, "https://b.com");
    }

    #[test]
    fn images_and_broken_links_are_not_links() {
        assert!(links("![alt](pic.png)").is_empty());
        assert!(links("[no url]").is_empty());
        // Unclosed: no link by brackets, but the URL in it is still a bare one.
        assert_eq!(
            links("[no close](https://example.com"),
            [(
                "https://example.com".to_string(),
                "https://example.com".to_string()
            )]
        );
        assert!(links("[empty]()").is_empty());
    }

    #[test]
    fn code_is_not_linked() {
        assert!(links("`[a](https://example.com)`").is_empty());
        assert!(links("use ``https://example.com`` here").is_empty());
        assert!(links("```\n[a](https://example.com)\nhttps://example.com\n```").is_empty());
        assert!(links("~~~md\n[a](b)\n~~~").is_empty());
        // Outside the code, still a link.
        assert_eq!(links("`x` [a](b) `y`").len(), 1);
    }

    #[test]
    fn link_at_covers_the_whole_link_and_its_ends() {
        let text = "ab [label](dest.md) cd";
        // On the brackets, the label and the destination.
        assert!(at(text, "[label]", 0).is_some());
        assert!(at(text, "label", 2).is_some());
        assert!(at(text, "dest", 1).is_some());
        let link = at(text, "[label]", 0).unwrap();
        assert_eq!(link.target, "dest.md");
        assert_eq!(&text[link.range.clone()], "[label](dest.md)");
        // Just after the closing parenthesis still counts (the caret there),
        // the text around it does not.
        assert!(link_at(&analyze_document(text), text, link.range.end).is_some());
        assert!(link_at(&analyze_document(text), text, link.range.start - 1).is_none());
        assert!(link_at(&analyze_document(text), text, link.range.end + 1).is_none());
    }

    #[test]
    fn link_at_works_on_any_line_and_in_empty_text() {
        let text = "first\n\nsecond [a](x)\nthird https://e.com/z\n";
        let doc = analyze_document(text);
        assert!(link_at(&doc, text, 0).is_none());
        assert!(link_at(&doc, text, 6).is_none());
        let off = text.find("[a]").unwrap() + 1;
        assert_eq!(link_at(&doc, text, off).unwrap().target, "x");
        let off = text.find("e.com").unwrap();
        assert_eq!(link_at(&doc, text, off).unwrap().target, "https://e.com/z");
        assert!(link_at(&doc, text, text.len()).is_none());
        let empty = analyze_document("");
        assert!(link_at(&empty, "", 0).is_none());
        assert!(link_at(&doc, text, 10_000).is_none());
    }

    #[test]
    fn link_at_ignores_code_and_frontmatter() {
        let text = "---\ntitle: https://example.com\n---\n`https://e.com`\n";
        let doc = analyze_document(text);
        for off in 0..text.len() {
            assert!(link_at(&doc, text, off).is_none(), "offset {off}");
        }
    }

    #[test]
    fn classifies_targets() {
        let base = Path::new("/notes/sub");
        assert_eq!(
            classify_target("https://example.com/a#b", Some(base)),
            Some(LinkTarget::Url("https://example.com/a#b".into()))
        );
        assert_eq!(
            classify_target("mailto:a@b.c", None),
            Some(LinkTarget::Url("mailto:a@b.c".into()))
        );
        assert_eq!(
            classify_target("www.example.com", None),
            Some(LinkTarget::Url("https://www.example.com".into()))
        );
        assert_eq!(
            classify_target("other.md", Some(base)),
            Some(LinkTarget::Path {
                path: "/notes/sub/other.md".into(),
                markdown: true
            })
        );
        // Dot segments, a fragment, a query and percent escapes.
        assert_eq!(
            classify_target("../a%20b/C.MD#intro?x=1", Some(base)),
            Some(LinkTarget::Path {
                path: "/notes/a b/C.MD".into(),
                markdown: true
            })
        );
        assert_eq!(
            classify_target("img/pic.png", Some(base)),
            Some(LinkTarget::Path {
                path: "/notes/sub/img/pic.png".into(),
                markdown: false
            })
        );
        assert_eq!(
            classify_target("/etc/hosts", Some(base)),
            Some(LinkTarget::Path {
                path: "/etc/hosts".into(),
                markdown: false
            })
        );
        assert_eq!(
            classify_target("file:///tmp/x%20y.md", None),
            Some(LinkTarget::Path {
                path: "/tmp/x y.md".into(),
                markdown: true
            })
        );
        assert_eq!(
            classify_target("#Some-Heading", None),
            Some(LinkTarget::Anchor("Some-Heading".into()))
        );
        // A relative path needs a folder; nothing to open without one.
        assert_eq!(classify_target("other.md", None), None);
        assert_eq!(classify_target("", Some(base)), None);
        assert_eq!(classify_target("#", Some(base)), None);
        assert_eq!(classify_target("file://remote/x", None), None);
    }

    #[test]
    fn file_uris_escape_what_they_must() {
        assert_eq!(
            file_uri(Path::new("/tmp/a b/é.txt")),
            "file:///tmp/a%20b/%C3%A9.txt"
        );
    }

    #[test]
    fn anchors_follow_github_slugs() {
        assert_eq!(heading_slug("Hello, World!"), "hello-world");
        assert_eq!(heading_slug("  Snake_case & more "), "snake_case--more");
        let text = "# Intro\n## Details\n## Details\n# Intro\n";
        let doc = analyze_document(text);
        assert_eq!(anchor_offset(&doc.outline, "intro"), Some(0));
        assert_eq!(anchor_offset(&doc.outline, "Details"), Some(8));
        assert_eq!(anchor_offset(&doc.outline, "details-1"), Some(19));
        assert_eq!(anchor_offset(&doc.outline, "intro-1"), Some(30));
        assert_eq!(anchor_offset(&doc.outline, "missing"), None);
    }
}
