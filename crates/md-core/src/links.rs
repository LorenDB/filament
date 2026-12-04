//! Finding the links in a document and working out what they point at, for
//! opening one with a click. Built on the inline analysis in
//! [`crate::syntax`], so a link in a code span or code block is not a link
//! here either.

use crate::syntax::{AnalyzedDocument, AnalyzedLine, BlockKind, OutlineItem, StyledSpan};
use std::collections::HashMap;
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

/// A link reference definition, `[label]: destination "title"`, which
/// reference links (`[text][label]`, `[label][]`, `[label]`) point through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkDefinition {
    /// The label as reference links match it ([`normalize_label`]).
    pub label: String,
    pub destination: String,
    pub title: Option<String>,
    /// From the `[` to the end of the destination, in the document.
    pub range: Range<usize>,
}

/// An inline link or image as the analysis lays it out (`[` or `![`, a
/// label, `](`, a destination and `)`, each its own span), or a bare URL.
struct InlineLink<'a> {
    /// In the line, from the `[` or `![` to the `)`; or the bare URL.
    range: Range<usize>,
    image: bool,
    bare: bool,
    url: &'a str,
}

/// The inline links and images on a line, and its bare URLs.
fn inline_links<'a>(line_text: &'a str, spans: &[StyledSpan]) -> Vec<InlineLink<'a>> {
    let span_text = |k: usize| line_text.get(spans[k].range.clone()).unwrap_or("");
    let is_syntax = |k: usize| spans[k].style.syntax && !spans[k].style.code;
    let mut found = Vec::new();
    let mut k = 0;
    while k < spans.len() {
        let t = span_text(k);
        if is_syntax(k) && (t == "[" || t == "![") {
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
                    found.push(InlineLink {
                        range: spans[k].range.start..spans[j].range.end,
                        image: t == "![",
                        bare: false,
                        url,
                    });
                    k = j + 1;
                    continue;
                }
            }
        } else if spans[k].style.link_label
            && !spans[k].style.syntax
            && (t.starts_with("http://") || t.starts_with("https://"))
        {
            found.push(InlineLink {
                range: spans[k].range.clone(),
                image: false,
                bare: true,
                url: t,
            });
        }
        k += 1;
    }
    found
}

/// The links on `line`, in order: inline links, bare URLs and autolinks
/// (`<https://…>`, `<mailto:…>`, `<name@example.com>`). Reference links need
/// the document's definitions: [`link_at`] finds those. `text` is the whole
/// document.
pub fn links_in_line(text: &str, line: &AnalyzedLine) -> Vec<Link> {
    let Some(line_text) = text.get(line.byte_range.clone()) else {
        return Vec::new();
    };
    let base = line.byte_range.start;
    let inline = inline_links(line_text, &line.spans);
    let mut links: Vec<Link> = inline
        .iter()
        .filter(|l| !l.image)
        .filter_map(|l| {
            let target = if l.bare {
                l.url.to_string()
            } else {
                destination(l.url)?
            };
            Some(Link {
                range: base + l.range.start..base + l.range.end,
                target,
            })
        })
        .collect();
    let atoms = atoms(&line.spans, &inline);
    let autolinks = if is_frontmatter(&line.kind) {
        Vec::new()
    } else {
        autolinks(line_text, &atoms)
    };
    for (range, target) in autolinks {
        links.push(Link {
            range: base + range.start..base + range.end,
            target,
        });
    }
    links.sort_by_key(|l| l.range.start);
    links
}

/// Frontmatter is metadata: its brackets and `<>` are not links.
fn is_frontmatter(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::FrontmatterFence { .. } | BlockKind::FrontmatterLine
    )
}

/// What the reference-link scan steps over whole: code spans, inline links
/// and images, and bare URLs. Sorted.
fn atoms(spans: &[StyledSpan], inline: &[InlineLink]) -> Vec<Range<usize>> {
    let mut atoms: Vec<Range<usize>> = Vec::new();
    for span in spans.iter().filter(|s| s.style.code) {
        match atoms.last_mut() {
            Some(last) if last.end == span.range.start => last.end = span.range.end,
            _ => atoms.push(span.range.clone()),
        }
    }
    atoms.extend(inline.iter().map(|l| l.range.clone()));
    atoms.sort_by_key(|r| r.start);
    atoms
}

/// The end of the atom that `i` is in, if it is in one.
fn atom_end(atoms: &[Range<usize>], i: usize) -> Option<usize> {
    atoms
        .iter()
        .find(|a| a.start <= i && i < a.end)
        .map(|a| a.end)
}

/// `<scheme:…>` and `<name@example.com>` autolinks outside `atoms`, with
/// their range in the line (without the `<>`) and target. `<http…>` ones are
/// bare URLs already.
fn autolinks(line: &str, atoms: &[Range<usize>]) -> Vec<(Range<usize>, String)> {
    let bytes = line.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = atom_end(atoms, i) {
            i = end;
            continue;
        }
        match bytes[i] {
            b'\\' => i += 2,
            b'<' => {
                let inner_start = i + 1;
                let close = line[inner_start..]
                    .find(|c: char| c == '>' || c == '<' || c.is_whitespace())
                    .map(|n| inner_start + n)
                    .filter(|&c| bytes[c] == b'>');
                match close {
                    Some(close) if atom_end(atoms, inner_start).is_none() => {
                        let inner = &line[inner_start..close];
                        if has_scheme(inner) && !inner.contains(|c: char| c.is_control()) {
                            found.push((inner_start..close, inner.to_string()));
                        } else if is_email(inner) {
                            found.push((inner_start..close, format!("mailto:{inner}")));
                        }
                        i = close + 1;
                    }
                    _ => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    found
}

/// Whether `s` is an email address as CommonMark's email autolinks take it.
fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    let local_ok = !local.is_empty()
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c));
    let domain_ok = !domain.is_empty()
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        });
    local_ok && domain_ok
}

/// A reference link that may be one, if its label is defined.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RefCandidate {
    /// In the line: `[text][label]`, `[label][]` or `[label]`.
    range: Range<usize>,
    label: String,
}

/// The `]` that closes the `[` at `open`, counting nested brackets and
/// stepping over escapes and `atoms`.
fn bracket_end(line: &str, open: usize, atoms: &[Range<usize>]) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if i > open
            && let Some(end) = atom_end(atoms, i)
        {
            i = end;
            continue;
        }
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'[' => depth += 1,
            b']' if depth <= 1 => return Some(i),
            b']' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// The `]` that ends a link label starting with the `[` at `open`. A label
/// has no unescaped brackets in it and is at most 999 characters.
fn label_end(line: &str, open: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = open + 1;
    while i < bytes.len() && i - open <= 1000 {
        match bytes[i] {
            b'\\' => i += 2,
            b'[' => return None,
            b']' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Whether a label can be one: not blank, and not a footnote (`[^1]`).
fn usable_label(label: &str) -> bool {
    !label.trim().is_empty() && !label.starts_with('^')
}

/// The reference links that `line` may hold, in order. A full reference
/// (`[text][label]`) comes before the shortcut its first part also is.
fn reference_candidates(line: &AnalyzedLine, line_text: &str) -> Vec<RefCandidate> {
    if is_frontmatter(&line.kind) {
        return Vec::new();
    }
    let inline = inline_links(line_text, &line.spans);
    let atoms = atoms(&line.spans, &inline);
    let checkbox = match &line.kind {
        BlockKind::TaskListItem { check_range, .. } => Some(check_range.start),
        _ => None,
    };
    let bytes = line_text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = atom_end(&atoms, i) {
            i = end;
            continue;
        }
        match bytes[i] {
            b'\\' => i += 2,
            // An image by reference is not a link: step over it.
            b'!' if bytes.get(i + 1) == Some(&b'[') => {
                i = match bracket_end(line_text, i + 1, &atoms) {
                    Some(close) if bytes.get(close + 1) == Some(&b'[') => {
                        label_end(line_text, close + 1).map_or(close + 1, |c| c + 1)
                    }
                    Some(close) => close + 1,
                    None => i + 2,
                };
            }
            b'[' if Some(i) != checkbox => {
                let Some(close) = bracket_end(line_text, i, &atoms) else {
                    i += 1;
                    continue;
                };
                let text = &line_text[i + 1..close];
                let after = close + 1;
                if bytes.get(after) == Some(&b'[')
                    && let Some(close2) = label_end(line_text, after)
                {
                    let label = &line_text[after + 1..close2];
                    let label = if label.trim().is_empty() { text } else { label };
                    if usable_label(label) {
                        found.push(RefCandidate {
                            range: i..close2 + 1,
                            label: label.to_string(),
                        });
                    }
                }
                if label_end(line_text, i) == Some(close) && usable_label(text) {
                    found.push(RefCandidate {
                        range: i..close + 1,
                        label: text.to_string(),
                    });
                    // Go on after the label: `[a][b]` may also be two shortcuts.
                    i = close + 1;
                } else {
                    // Brackets inside: look for references within.
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    found
}

/// A reference label as CommonMark matches it: without the whitespace
/// around it, each run of whitespace inside as one space, and case-folded.
pub fn normalize_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for (n, word) in label.split_whitespace().enumerate() {
        if n > 0 {
            out.push(' ');
        }
        for c in word.chars() {
            match c {
                // Folded in full, as Unicode case folding does.
                'ß' | 'ẞ' => out.push_str("ss"),
                _ => out.extend(c.to_lowercase()),
            }
        }
    }
    out
}

/// A definition parsed from one line.
struct ParsedDefinition<'a> {
    /// The `[`, in the line.
    start: usize,
    label: &'a str,
    destination: String,
    title: Option<String>,
    destination_end: usize,
}

fn skip_blanks(line: &str, i: usize) -> usize {
    i + line[i..].len() - line[i..].trim_start_matches([' ', '\t']).len()
}

/// `line` as a link reference definition, if it is one. The destination
/// and title are on the line (CommonMark also lets them go on the next).
fn parse_definition(line: &str) -> Option<ParsedDefinition<'_>> {
    let start = line.len() - line.trim_start_matches(' ').len();
    if start > 3 || line.as_bytes().get(start) != Some(&b'[') {
        return None;
    }
    let close = label_end(line, start)?;
    let label = &line[start + 1..close];
    if !usable_label(label) || line.as_bytes().get(close + 1) != Some(&b':') {
        return None;
    }
    let dest_start = skip_blanks(line, close + 2);
    let (destination, destination_end) = if let Some(rest) = line[dest_start..].strip_prefix('<') {
        let end = rest.find(['>', '<'])?;
        if rest.as_bytes()[end] != b'>' {
            return None;
        }
        (unescape(&rest[..end]), dest_start + end + 2)
    } else {
        let len = line[dest_start..]
            .find(char::is_whitespace)
            .unwrap_or(line.len() - dest_start);
        if len == 0 {
            return None;
        }
        (
            unescape(&line[dest_start..dest_start + len]),
            dest_start + len,
        )
    };
    let title_start = skip_blanks(line, destination_end);
    let title = if title_start == line.len() {
        None
    } else {
        if title_start == destination_end {
            return None;
        }
        let rest = &line[title_start..];
        let close = match rest.chars().next()? {
            '"' => '"',
            '\'' => '\'',
            '(' => ')',
            _ => return None,
        };
        let mut end = None;
        let mut chars = rest.char_indices().skip(1);
        while let Some((at, c)) = chars.next() {
            if c == '\\' {
                chars.next();
            } else if c == close {
                end = Some(at);
                break;
            }
        }
        let end = end?;
        if !rest[end + 1..].trim().is_empty() {
            return None;
        }
        Some(unescape(&rest[1..end]))
    };
    Some(ParsedDefinition {
        start,
        label,
        destination,
        title,
        destination_end,
    })
}

/// The link reference definitions in the document, by normalized label.
/// As in CommonMark, the first definition of a label wins, and a definition
/// cannot interrupt a paragraph.
pub fn link_definitions(doc: &AnalyzedDocument, text: &str) -> HashMap<String, LinkDefinition> {
    let mut defs: HashMap<String, LinkDefinition> = HashMap::new();
    // Whether a definition may start on this line: not in the middle of a
    // paragraph, a list item, a quote, or code.
    let mut can_start = true;
    for line in &doc.lines {
        let line_text = text.get(line.byte_range.clone()).unwrap_or("");
        match &line.kind {
            BlockKind::Paragraph if line_text.trim().is_empty() => can_start = true,
            BlockKind::Paragraph => match parse_definition(line_text).filter(|_| can_start) {
                Some(def) => {
                    let base = line.byte_range.start;
                    let label = normalize_label(def.label);
                    defs.entry(label.clone()).or_insert(LinkDefinition {
                        label,
                        destination: def.destination,
                        title: def.title,
                        range: base + def.start..base + def.destination_end,
                    });
                }
                None => can_start = false,
            },
            BlockKind::Heading { .. }
            | BlockKind::ThematicBreak
            | BlockKind::CodeFence { .. }
            | BlockKind::FrontmatterFence { .. } => can_start = true,
            _ => can_start = false,
        }
    }
    defs
}

/// The link at byte `offset` of `text` (a click, or the caret), if any. The
/// link's first byte and the position just after its last both count.
/// Reference links resolve through the document's definitions, and a
/// definition is a link to its destination.
pub fn link_at(doc: &AnalyzedDocument, text: &str, offset: usize) -> Option<Link> {
    let idx = doc.lines.partition_point(|l| l.byte_range.end < offset);
    let line = doc.lines.get(idx)?;
    if line.byte_range.start > offset {
        return None;
    }
    let contains = |r: &Range<usize>| r.start <= offset && offset <= r.end;
    if let Some(link) = links_in_line(text, line)
        .into_iter()
        .find(|l| contains(&l.range))
    {
        return Some(link);
    }
    // The definitions are gathered only when the offset is on something
    // that may need them.
    let line_text = text.get(line.byte_range.clone())?;
    let base = line.byte_range.start;
    let on_definition = matches!(line.kind, BlockKind::Paragraph)
        && parse_definition(line_text)
            .is_some_and(|d| contains(&(base + d.start..base + d.destination_end)));
    let candidates: Vec<RefCandidate> = reference_candidates(line, line_text)
        .into_iter()
        .filter(|c| contains(&(base + c.range.start..base + c.range.end)))
        .collect();
    if !on_definition && candidates.is_empty() {
        return None;
    }
    let defs = link_definitions(doc, text);
    if on_definition && let Some(def) = defs.values().find(|d| contains(&d.range)) {
        return Some(Link {
            range: def.range.clone(),
            target: def.destination.clone(),
        });
    }
    candidates.into_iter().find_map(|c| {
        defs.get(&normalize_label(&c.label)).map(|def| Link {
            range: base + c.range.start..base + c.range.end,
            target: def.destination.clone(),
        })
    })
}

/// The heading that a link to another document names (`other.md#setup` →
/// `setup`), percent-decoded. None for web addresses, whose fragment is the
/// browser's business.
pub fn link_fragment(target: &str) -> Option<String> {
    let target = target.trim();
    if has_scheme(target) && !target.starts_with("file:") {
        return None;
    }
    let (_, fragment) = target.split_once('#')?;
    let fragment = percent_decode(fragment);
    (!fragment.is_empty()).then_some(fragment)
}

/// Drops the backslash of each backslash escape.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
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
    out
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
    let out = unescape(dest);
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
pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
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

    /// The link at the `nth_byte` of the first `needle`, as (text, target).
    fn link_on(text: &str, needle: &str, nth_byte: usize) -> Option<(String, String)> {
        at(text, needle, nth_byte).map(|l| (text[l.range].to_string(), l.target))
    }

    #[test]
    fn reference_links_resolve_through_definitions() {
        let text = "See [the docs][docs], [Docs][] and [docs].\n\n\
                    [docs]: https://example.com/docs \"The docs\"\n";
        let want = |s: &str| Some((s.to_string(), "https://example.com/docs".to_string()));
        assert_eq!(link_on(text, "[the docs]", 0), want("[the docs][docs]"));
        assert_eq!(link_on(text, "[the docs]", 13), want("[the docs][docs]"));
        assert_eq!(link_on(text, "[Docs][]", 1), want("[Docs][]"));
        assert_eq!(link_on(text, "[docs].", 2), want("[docs]"));
        // The text around them is not a link.
        assert_eq!(link_on(text, "See", 0), None);
        assert_eq!(link_on(text, " and", 2), None);
    }

    #[test]
    fn definitions_may_come_before_or_after_and_the_first_wins() {
        let text = "[a]: first.md\n\nUse [a] and [b].\n\n[A]: second.md\n[b]: <my file.md> 'B'\n";
        assert_eq!(link_on(text, "[a] and", 1).unwrap().1, "first.md");
        assert_eq!(link_on(text, "[b].", 1).unwrap().1, "my file.md");
        let doc = analyze_document(text);
        let defs = link_definitions(&doc, text);
        assert_eq!(defs.len(), 2);
        assert_eq!(defs["a"].destination, "first.md");
        assert_eq!(defs["b"].title.as_deref(), Some("B"));
        assert_eq!(&text[defs["b"].range.clone()], "[b]: <my file.md>");
    }

    #[test]
    fn labels_match_as_commonmark_says() {
        assert_eq!(normalize_label("  Foo \t Bar\n"), "foo bar");
        assert_eq!(normalize_label("ẞ"), normalize_label("SS"));
        assert_eq!(normalize_label("Straße"), "strasse");
        assert_eq!(normalize_label("ΑΓΩ"), "αγω");
        let text =
            "[The   Rust\tBook][] is good.\n\n[the rust book]: https://doc.rust-lang.org/book/\n";
        assert_eq!(
            link_on(text, "[The", 3).unwrap().1,
            "https://doc.rust-lang.org/book/"
        );
    }

    #[test]
    fn titles_in_each_form_are_not_part_of_the_target() {
        for line in [
            "[x]: https://e.com \"Title\"",
            "[x]: https://e.com 'Title'",
            "[x]: https://e.com (Title)",
            "[x]:   <https://e.com>   \"Title\"  ",
            "   [x]: https://e.com",
        ] {
            let def = parse_definition(line).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(def.destination, "https://e.com", "{line}");
            assert!(def.title.as_deref().is_none_or(|t| t == "Title"), "{line}");
        }
        assert_eq!(
            parse_definition("[x]: a\\_b \"say \\\"hi\\\"\"")
                .unwrap()
                .title
                .as_deref(),
            Some("say \"hi\"")
        );
        for not_one in [
            "    [x]: https://e.com",
            "[x] : https://e.com",
            "[x]:",
            "[]: https://e.com",
            "[^1]: A footnote.",
            "[x]: https://e.com \"unclosed",
            "[x]: https://e.com \"title\" trailing",
            "[a[b]]: https://e.com",
        ] {
            assert!(parse_definition(not_one).is_none(), "{not_one}");
        }
    }

    #[test]
    fn undefined_references_and_lookalikes_are_not_links() {
        let text = "Plain [brackets], a [full][missing] one, [^1] a footnote,\n\
                    an ![image][pic] and `[code][docs]`.\n\n\
                    - [x] done [docs]\n\n\
                    [docs]: https://example.com\n[pic]: pic.png\n[x]: https://x.example\n";
        assert_eq!(link_on(text, "[brackets]", 1), None);
        assert_eq!(link_on(text, "[full]", 1), None);
        assert_eq!(link_on(text, "[^1]", 1), None);
        assert_eq!(link_on(text, "![image]", 3), None);
        assert_eq!(link_on(text, "[code]", 1), None);
        // A task's checkbox is not a link even when its label is defined.
        assert_eq!(link_on(text, "[x] done", 1), None);
        assert_eq!(
            link_on(text, "[docs]\n", 1).unwrap().1,
            "https://example.com"
        );
    }

    #[test]
    fn a_definition_cannot_interrupt_a_paragraph() {
        let text = "Some text\n[a]: https://a.example\n\n[b]: https://b.example\n[c]: https://c.example\n\n- item\n[d]: https://d.example\n\n```\n[e]: https://e.example\n```\n";
        let doc = analyze_document(text);
        let mut labels: Vec<String> = link_definitions(&doc, text).into_keys().collect();
        labels.sort();
        assert_eq!(labels, ["b", "c"]);
    }

    #[test]
    fn a_definition_is_a_link_to_its_destination() {
        let text = "Read [it].\n\n[it]: notes/other.md\n";
        assert_eq!(
            link_on(text, "[it]:", 0),
            Some((
                "[it]: notes/other.md".to_string(),
                "notes/other.md".to_string()
            ))
        );
        assert_eq!(link_on(text, "other.md", 3).unwrap().1, "notes/other.md");
    }

    #[test]
    fn reference_links_can_hold_formatting_and_images() {
        let text = "[**bold** `code]`][r] and [![badge](b.svg)][r]\n\n[r]: https://r.example\n";
        assert_eq!(
            link_on(text, "**bold", 3),
            Some((
                "[**bold** `code]`][r]".to_string(),
                "https://r.example".to_string()
            ))
        );
        assert_eq!(link_on(text, "badge", 0).unwrap().1, "https://r.example");
    }

    #[test]
    fn autolinks_and_mailto() {
        let text = "Write <mailto:me@example.com>, <someone@example.org> or [me](mailto:me@x.org); \
                    <HTTPS://EXAMPLE.COM> and <irc://irc.example.net/chan>. Not <b>html</b>, \
                    <not an@email.com> or `<a@b.c>`.";
        let found = links(text);
        let targets: Vec<&str> = found.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(
            targets,
            [
                "mailto:me@example.com",
                "mailto:someone@example.org",
                "mailto:me@x.org",
                "HTTPS://EXAMPLE.COM",
                "irc://irc.example.net/chan",
            ]
        );
        // The `<>` are not part of an autolink.
        assert_eq!(found[1].0, "someone@example.org");
        assert_eq!(
            classify_target("mailto:me@example.com", None),
            Some(LinkTarget::Url("mailto:me@example.com".into()))
        );
    }

    #[test]
    fn emails_follow_the_autolink_rules() {
        for ok in [
            "a@b.c",
            "first.last+tag@sub.example-site.org",
            "x@localhost",
        ] {
            assert!(is_email(ok), "{ok}");
        }
        for bad in ["@b.c", "a@", "a@-b.c", "a@b..c", "a b@c.d", "a@b_c.d", "a"] {
            assert!(!is_email(bad), "{bad}");
        }
    }

    #[test]
    fn fragments_of_links_to_documents() {
        assert_eq!(link_fragment("other.md#set-up"), Some("set-up".into()));
        assert_eq!(link_fragment("a%20b.md#caf%C3%A9"), Some("café".into()));
        assert_eq!(link_fragment("file:///n/a.md#x"), Some("x".into()));
        assert_eq!(link_fragment("other.md"), None);
        assert_eq!(link_fragment("other.md#"), None);
        assert_eq!(link_fragment("https://e.com/a#b"), None);
    }
}
