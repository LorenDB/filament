use crate::frontmatter::{FrontmatterBlock, parse_frontmatter};
use std::ops::Range;

/// Visual classification of a logical Markdown line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    FrontmatterFence {
        is_opening: bool,
    },
    FrontmatterLine,
    Heading {
        level: u8,
        /// Byte length of the leading `#... ` marker (including trailing spaces).
        marker_len: usize,
    },
    CodeFence {
        is_opening: bool,
        /// Byte range of the language info string relative to the line start.
        lang_range: Option<Range<usize>>,
    },
    CodeLine {
        lang: String,
    },
    Blockquote {
        depth: usize,
        /// Byte length of the leading `> ` markers.
        marker_len: usize,
    },
    ListItem {
        indent: usize,
        /// Byte range of the marker (`- `, `* `, `1. `) relative to line start.
        marker_range: Range<usize>,
        ordered: bool,
    },
    TaskListItem {
        indent: usize,
        /// Byte range of the list bullet (`- `, `* `, `+ `) relative to line start.
        marker_range: Range<usize>,
        /// Byte range of `[ ]` or `[x]` relative to line start.
        check_range: Range<usize>,
        checked: bool,
    },
    ThematicBreak,
    TableRow {
        is_separator: bool,
    },
}

/// Style flags for a byte span within a line. Every character of the source
/// remains visible; syntax markers carry `SYNTAX` so the renderer can style
/// them distinctly (muted at rest, accented on the active line) without hiding them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpanStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link_label: bool,
    pub link_url: bool,
    pub syntax: bool,
    pub accent_marker: bool,
    pub dim: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    /// Byte range relative to the line's start.
    pub range: Range<usize>,
    pub style: SpanStyle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzedLine {
    /// 0-based line index.
    pub line_index: usize,
    /// Byte range in the full document (excluding trailing `\n`).
    pub byte_range: Range<usize>,
    pub kind: BlockKind,
    /// Non-overlapping spans sorted by `range.start`, covering styled regions.
    pub spans: Vec<StyledSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub level: u8,
    pub title: String,
    pub line_index: usize,
    pub byte_offset: usize,
}

#[derive(Debug, Clone, Default)]
pub struct AnalyzedDocument {
    pub lines: Vec<AnalyzedLine>,
    pub outline: Vec<OutlineItem>,
    pub frontmatter: Option<FrontmatterBlock>,
}

/// Options for [`analyze_document_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalyzeOptions {
    /// Recognize a leading TOML (`+++`) or YAML (`---`) frontmatter block.
    /// When `false`, every line is analyzed as ordinary Markdown, so a leading
    /// `---` is a thematic break.
    pub frontmatter: bool,
}

impl Default for AnalyzeOptions {
    fn default() -> Self {
        Self { frontmatter: true }
    }
}

/// Parses `text` into per-line block classifications, inline style spans,
/// optional TOML/YAML frontmatter, and a heading outline. Every byte of every
/// line is preserved 1:1.
pub fn analyze_document(text: &str) -> AnalyzedDocument {
    analyze_document_with(text, AnalyzeOptions::default())
}

/// [`analyze_document`] with explicit [`AnalyzeOptions`].
pub fn analyze_document_with(text: &str, options: AnalyzeOptions) -> AnalyzedDocument {
    let frontmatter = if options.frontmatter {
        parse_frontmatter(text)
    } else {
        None
    };
    let fm_lines = frontmatter.as_ref().map(|fm| fm.line_range.clone());

    let mut lines = Vec::new();
    let mut outline = Vec::new();

    // Active fenced code block state: (fence_char, fence_len, language).
    let mut active_fence: Option<(char, usize, String)> = None;

    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut line_index = 0usize;

    loop {
        let start = pos;
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
        let end = pos;
        let line = &text[start..end];

        let (kind, spans) = if let Some(ref fm_range) = fm_lines
            && fm_range.contains(&line_index)
        {
            if line_index == fm_range.start {
                (
                    BlockKind::FrontmatterFence { is_opening: true },
                    vec![StyledSpan {
                        range: 0..line.len(),
                        style: SpanStyle {
                            code: true,
                            syntax: true,
                            ..Default::default()
                        },
                    }],
                )
            } else if line_index + 1 == fm_range.end {
                (
                    BlockKind::FrontmatterFence { is_opening: false },
                    vec![StyledSpan {
                        range: 0..line.len(),
                        style: SpanStyle {
                            code: true,
                            syntax: true,
                            ..Default::default()
                        },
                    }],
                )
            } else {
                (BlockKind::FrontmatterLine, analyze_frontmatter_line(line))
            }
        } else {
            analyze_line(line, &mut active_fence)
        };

        if let BlockKind::Heading { level, marker_len } = &kind {
            let raw_title = line[*marker_len..].trim();
            // Strip optional closing `###` sequence for the outline label.
            let title = raw_title.trim_end_matches('#').trim().to_string();
            outline.push(OutlineItem {
                level: *level,
                title: if title.is_empty() {
                    "(untitled heading)".to_string()
                } else {
                    title
                },
                line_index,
                byte_offset: start,
            });
        }

        lines.push(AnalyzedLine {
            line_index,
            byte_range: start..end,
            kind,
            spans,
        });

        line_index += 1;
        if pos >= bytes.len() {
            break;
        }
        pos += 1; // skip '\n'
    }

    let mut doc = AnalyzedDocument {
        lines,
        outline,
        frontmatter,
    };
    // Reference links and their definitions need the whole document.
    crate::links::style_references(&mut doc, text);
    doc
}

fn analyze_frontmatter_line(line: &str) -> Vec<StyledSpan> {
    if line.is_empty() {
        return Vec::new();
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return vec![StyledSpan {
            range: 0..line.len(),
            style: SpanStyle {
                code: true,
                syntax: true,
                ..Default::default()
            },
        }];
    }
    let sep = line.find('=').or_else(|| line.find(':'));
    if let Some(idx) = sep {
        let mut spans = Vec::new();
        if idx > 0 {
            spans.push(StyledSpan {
                range: 0..idx,
                style: SpanStyle {
                    code: true,
                    accent_marker: true,
                    ..Default::default()
                },
            });
        }
        spans.push(StyledSpan {
            range: idx..(idx + 1),
            style: SpanStyle {
                code: true,
                syntax: true,
                ..Default::default()
            },
        });
        if idx + 1 < line.len() {
            spans.push(StyledSpan {
                range: (idx + 1)..line.len(),
                style: SpanStyle {
                    code: true,
                    ..Default::default()
                },
            });
        }
        spans
    } else {
        vec![StyledSpan {
            range: 0..line.len(),
            style: SpanStyle {
                code: true,
                ..Default::default()
            },
        }]
    }
}

fn analyze_line(
    line: &str,
    active_fence: &mut Option<(char, usize, String)>,
) -> (BlockKind, Vec<StyledSpan>) {
    // 1. Inside a fenced code block?
    if let Some((fence_ch, fence_len, ref lang)) = *active_fence {
        if is_closing_fence(line, fence_ch, fence_len) {
            *active_fence = None;
            let spans = if line.is_empty() {
                Vec::new()
            } else {
                vec![StyledSpan {
                    range: 0..line.len(),
                    style: SpanStyle {
                        code: true,
                        syntax: true,
                        ..Default::default()
                    },
                }]
            };
            return (
                BlockKind::CodeFence {
                    is_opening: false,
                    lang_range: None,
                },
                spans,
            );
        } else {
            let spans = if line.is_empty() {
                Vec::new()
            } else {
                vec![StyledSpan {
                    range: 0..line.len(),
                    style: SpanStyle {
                        code: true,
                        ..Default::default()
                    },
                }]
            };
            return (BlockKind::CodeLine { lang: lang.clone() }, spans);
        }
    }

    // 2. Opening code fence?
    if let Some((fence_ch, fence_len, fence_end, lang_range)) = parse_opening_fence(line) {
        let lang = lang_range
            .as_ref()
            .map(|r| line[r.clone()].to_string())
            .unwrap_or_default();
        *active_fence = Some((fence_ch, fence_len, lang));
        let mut spans = vec![StyledSpan {
            range: 0..fence_end,
            style: SpanStyle {
                code: true,
                syntax: true,
                ..Default::default()
            },
        }];
        if let Some(ref lr) = lang_range {
            spans.push(StyledSpan {
                range: lr.clone(),
                style: SpanStyle {
                    code: true,
                    accent_marker: true,
                    ..Default::default()
                },
            });
        }
        return (
            BlockKind::CodeFence {
                is_opening: true,
                lang_range,
            },
            spans,
        );
    }

    // 3. ATX Heading (`#` .. `######` + space or EOL)
    if let Some((level, marker_len)) = parse_heading(line) {
        let mut spans = vec![StyledSpan {
            range: 0..marker_len,
            style: SpanStyle {
                syntax: true,
                bold: true,
                ..Default::default()
            },
        }];
        let mut inline = parse_inline(
            line,
            marker_len,
            line.len(),
            SpanStyle {
                bold: true,
                ..Default::default()
            },
        );
        spans.append(&mut inline);
        return (BlockKind::Heading { level, marker_len }, spans);
    }

    // 4. Thematic break (`---`, `***`, `___`)
    if is_thematic_break(line) {
        return (
            BlockKind::ThematicBreak,
            vec![StyledSpan {
                range: 0..line.len(),
                style: SpanStyle {
                    syntax: true,
                    ..Default::default()
                },
            }],
        );
    }

    // 5. Blockquote (`> ...`)
    if let Some((depth, marker_len)) = parse_blockquote(line) {
        let mut spans = vec![StyledSpan {
            range: 0..marker_len,
            style: SpanStyle {
                syntax: true,
                accent_marker: true,
                ..Default::default()
            },
        }];
        let mut inline = parse_inline(
            line,
            marker_len,
            line.len(),
            SpanStyle {
                italic: true,
                ..Default::default()
            },
        );
        spans.append(&mut inline);
        return (BlockKind::Blockquote { depth, marker_len }, spans);
    }

    // 6. Task list item (`- [ ] `, `- [x] `, `* [X] `)
    if let Some((indent, marker_range, check_range, checked)) = parse_task_list_item(line) {
        let content_start = (check_range.end + 1).min(line.len());
        let mut spans = vec![
            StyledSpan {
                range: marker_range.clone(),
                style: SpanStyle {
                    syntax: true,
                    accent_marker: true,
                    ..Default::default()
                },
            },
            StyledSpan {
                range: check_range.clone(),
                style: SpanStyle {
                    code: true,
                    accent_marker: checked,
                    syntax: !checked,
                    bold: checked,
                    ..Default::default()
                },
            },
        ];
        let base = if checked {
            SpanStyle {
                strike: true,
                dim: true,
                ..Default::default()
            }
        } else {
            SpanStyle::default()
        };
        let mut inline = parse_inline(line, content_start, line.len(), base);
        spans.append(&mut inline);
        return (
            BlockKind::TaskListItem {
                indent,
                marker_range,
                check_range,
                checked,
            },
            spans,
        );
    }

    // 7. Unordered or ordered list item
    if let Some((indent, marker_range, ordered)) = parse_list_item(line) {
        let content_start = marker_range.end;
        let mut spans = vec![StyledSpan {
            range: marker_range.clone(),
            style: SpanStyle {
                syntax: true,
                accent_marker: true,
                bold: true,
                ..Default::default()
            },
        }];
        let mut inline = parse_inline(line, content_start, line.len(), SpanStyle::default());
        spans.append(&mut inline);
        return (
            BlockKind::ListItem {
                indent,
                marker_range,
                ordered,
            },
            spans,
        );
    }

    // 8. Pipe table row (`| a | b |`)
    if let Some(is_separator) = parse_table_row(line) {
        let spans = if is_separator {
            vec![StyledSpan {
                range: 0..line.len(),
                style: SpanStyle {
                    code: true,
                    syntax: true,
                    ..Default::default()
                },
            }]
        } else {
            parse_table_spans(line)
        };
        return (BlockKind::TableRow { is_separator }, spans);
    }

    // 9. Plain paragraph with inline Markdown
    let spans = parse_inline(line, 0, line.len(), SpanStyle::default());
    (BlockKind::Paragraph, spans)
}

fn leading_spaces(line: &str) -> usize {
    line.bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count()
}

fn parse_opening_fence(line: &str) -> Option<(char, usize, usize, Option<Range<usize>>)> {
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let fence_len = rest.bytes().take_while(|&b| b == first as u8).count();
    if fence_len < 3 {
        return None;
    }
    let after = &rest[fence_len..];
    // Backtick fences cannot contain backticks in the info string.
    if first == '`' && after.contains('`') {
        return None;
    }
    let fence_end = indent + fence_len;
    let trimmed = after.trim();
    let lang_range = if trimmed.is_empty() {
        None
    } else {
        let rel_start = after.find(|c: char| !c.is_whitespace()).unwrap_or(0);
        let rel_end = after[rel_start..]
            .find(char::is_whitespace)
            .map(|i| rel_start + i)
            .unwrap_or(after.len());
        Some((fence_end + rel_start)..(fence_end + rel_end))
    };
    Some((first, fence_len, fence_end, lang_range))
}

fn is_closing_fence(line: &str, fence_ch: char, min_len: usize) -> bool {
    let indent = leading_spaces(line);
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    let count = rest.bytes().take_while(|&b| b == fence_ch as u8).count();
    count >= min_len && rest[count..].trim().is_empty()
}

fn parse_heading(line: &str) -> Option<(u8, usize)> {
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let after = &rest[hashes..];
    if after.is_empty() {
        Some((hashes as u8, indent + hashes))
    } else if after.starts_with(' ') || after.starts_with('\t') {
        let ws = after
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        Some((hashes as u8, indent + hashes + ws))
    } else {
        None
    }
}

fn is_thematic_break(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < 3 {
        return false;
    }
    let first = match trimmed.bytes().next() {
        Some(b @ (b'-' | b'*' | b'_')) => b,
        _ => return false,
    };
    let mut count = 0usize;
    for b in trimmed.bytes() {
        if b == first {
            count += 1;
        } else if b != b' ' && b != b'\t' {
            return false;
        }
    }
    count >= 3
}

fn parse_blockquote(line: &str) -> Option<(usize, usize)> {
    let mut i = leading_spaces(line);
    if i > 3 {
        return None;
    }
    let bytes = line.as_bytes();
    let mut depth = 0usize;
    while i < bytes.len() && bytes[i] == b'>' {
        depth += 1;
        i += 1;
        if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == b' ' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                i += 1;
            } else {
                break;
            }
        }
    }
    if depth > 0 { Some((depth, i)) } else { None }
}

fn parse_task_list_item(line: &str) -> Option<(usize, Range<usize>, Range<usize>, bool)> {
    let indent = leading_spaces(line);
    let rest = &line[indent..];
    let bytes = rest.as_bytes();
    if bytes.len() < 5 {
        return None;
    }
    if !matches!(bytes[0], b'-' | b'*' | b'+') || bytes[1] != b' ' {
        return None;
    }
    if bytes[2] != b'[' || bytes[4] != b']' {
        return None;
    }
    let checked = match bytes[3] {
        b' ' => false,
        b'x' | b'X' => true,
        _ => return None,
    };
    if bytes.len() > 5 && bytes[5] != b' ' && bytes[5] != b'\t' {
        return None;
    }
    let marker_range = indent..(indent + 2);
    let check_range = (indent + 2)..(indent + 5);
    Some((indent, marker_range, check_range, checked))
}

fn parse_list_item(line: &str) -> Option<(usize, Range<usize>, bool)> {
    let indent = leading_spaces(line);
    let rest = &line[indent..];
    let bytes = rest.as_bytes();
    if bytes.len() >= 2
        && matches!(bytes[0], b'-' | b'*' | b'+')
        && (bytes[1] == b' ' || bytes[1] == b'\t')
    {
        return Some((indent, indent..(indent + 2), false));
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && digits <= 9
        && bytes.len() >= digits + 2
        && matches!(bytes[digits], b'.' | b')')
        && (bytes[digits + 1] == b' ' || bytes[digits + 1] == b'\t')
    {
        return Some((indent, indent..(indent + digits + 2), true));
    }
    None
}

fn parse_table_row(line: &str) -> Option<bool> {
    let trimmed = line.trim();
    if !trimmed.starts_with('|') || !trimmed.ends_with('|') || trimmed.len() < 3 {
        return None;
    }
    let is_sep = trimmed
        .bytes()
        .all(|b| matches!(b, b'|' | b'-' | b':' | b' ' | b'\t'))
        && trimmed.contains('-');
    Some(is_sep)
}

fn parse_table_spans(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut cell_start = 0;
    while i < bytes.len() {
        if bytes[i] == b'|' {
            if cell_start < i {
                spans.extend(parse_inline(line, cell_start, i, SpanStyle::default()));
            }
            spans.push(StyledSpan {
                range: i..(i + 1),
                style: SpanStyle {
                    syntax: true,
                    code: true,
                    ..Default::default()
                },
            });
            cell_start = i + 1;
        }
        i += 1;
    }
    if cell_start < bytes.len() {
        spans.extend(parse_inline(
            line,
            cell_start,
            bytes.len(),
            SpanStyle::default(),
        ));
    }
    spans
}

/// Inline spans for a standalone fragment of Markdown (a table cell, the text of
/// a list item, ...), with ranges relative to `text`. Plain text without any
/// style is not covered by a span.
pub(crate) fn inline_spans(text: &str) -> Vec<StyledSpan> {
    parse_inline(text, 0, text.len(), SpanStyle::default())
}

/// Parses inline Markdown spans within `line[start..end]`, preserving all syntax
/// characters with `SpanStyle { syntax: true, .. }`.
fn parse_inline(line: &str, start: usize, end: usize, base: SpanStyle) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let mut i = start;
    let mut plain_start = start;

    let flush_plain = |spans: &mut Vec<StyledSpan>, from: usize, to: usize, base: SpanStyle| {
        if from < to && base != SpanStyle::default() {
            spans.push(StyledSpan {
                range: from..to,
                style: base,
            });
        }
    };

    while i < end {
        let b = bytes[i];

        // Backslash escape: keep `\` as syntax, next char as plain.
        if b == b'\\' && i + 1 < end && bytes[i + 1].is_ascii_punctuation() {
            flush_plain(&mut spans, plain_start, i, base);
            spans.push(StyledSpan {
                range: i..(i + 1),
                style: SpanStyle {
                    syntax: true,
                    ..base
                },
            });
            let next_end = next_char_end(line, i + 1);
            if base != SpanStyle::default() {
                spans.push(StyledSpan {
                    range: (i + 1)..next_end,
                    style: base,
                });
            }
            i = next_end;
            plain_start = i;
            continue;
        }

        // Inline code: `...` or ``...``
        if b == b'`' {
            let tick_len = bytes[i..end].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_start) = find_closing_ticks(bytes, i + tick_len, end, tick_len) {
                flush_plain(&mut spans, plain_start, i, base);
                spans.push(StyledSpan {
                    range: i..(i + tick_len),
                    style: SpanStyle {
                        code: true,
                        syntax: true,
                        ..base
                    },
                });
                if i + tick_len < close_start {
                    spans.push(StyledSpan {
                        range: (i + tick_len)..close_start,
                        style: SpanStyle { code: true, ..base },
                    });
                }
                spans.push(StyledSpan {
                    range: close_start..(close_start + tick_len),
                    style: SpanStyle {
                        code: true,
                        syntax: true,
                        ..base
                    },
                });
                i = close_start + tick_len;
                plain_start = i;
                continue;
            }
        }

        // Image `![alt](url)` or Link `[label](url)`
        if (b == b'!' && i + 1 < end && bytes[i + 1] == b'[') || b == b'[' {
            let is_img = b == b'!';
            let bracket_open = if is_img { i + 1 } else { i };
            if let Some((bracket_close, paren_close)) = find_link(bytes, bracket_open, end) {
                flush_plain(&mut spans, plain_start, i, base);
                // `[` or `![`
                spans.push(StyledSpan {
                    range: i..(bracket_open + 1),
                    style: SpanStyle {
                        syntax: true,
                        accent_marker: is_img,
                        ..base
                    },
                });
                // Label
                if bracket_open + 1 < bracket_close {
                    spans.push(StyledSpan {
                        range: (bracket_open + 1)..bracket_close,
                        style: SpanStyle {
                            link_label: true,
                            ..base
                        },
                    });
                }
                // `](`
                spans.push(StyledSpan {
                    range: bracket_close..(bracket_close + 2),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                // URL, and the title after it, muted like a definition's
                let inner_start = bracket_close + 2;
                if inner_start < paren_close {
                    let inner = &line[inner_start..paren_close];
                    let (url_end, title) = match crate::links::split_link_title(inner) {
                        Some((url_end, title_start)) => (
                            inner_start + url_end,
                            Some((
                                inner_start + title_start,
                                inner_start + inner.trim_end().len(),
                            )),
                        ),
                        None => (paren_close, None),
                    };
                    spans.push(StyledSpan {
                        range: inner_start..url_end,
                        style: SpanStyle {
                            link_url: true,
                            syntax: true,
                            ..base
                        },
                    });
                    if let Some((from, to)) = title {
                        spans.push(StyledSpan {
                            range: from..to,
                            style: SpanStyle { dim: true, ..base },
                        });
                    }
                }
                // `)`
                spans.push(StyledSpan {
                    range: paren_close..(paren_close + 1),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                i = paren_close + 1;
                plain_start = i;
                continue;
            }
        }

        // Strikethrough `~~...~~`
        if b == b'~' && i + 1 < end && bytes[i + 1] == b'~' {
            if let Some(close) = find_delimiter(bytes, i + 2, end, b"~~") {
                flush_plain(&mut spans, plain_start, i, base);
                spans.push(StyledSpan {
                    range: i..(i + 2),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                let inner_style = SpanStyle {
                    strike: true,
                    ..base
                };
                spans.extend(parse_inline(line, i + 2, close, inner_style));
                spans.push(StyledSpan {
                    range: close..(close + 2),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                i = close + 2;
                plain_start = i;
                continue;
            }
        }

        // Bold+Italic `***...***` or `___...___`
        if (b == b'*' || b == b'_') && i + 2 < end && bytes[i + 1] == b && bytes[i + 2] == b {
            let delim = [b, b, b];
            let ok_boundary = b == b'*' || is_underscore_open_ok(bytes, i, start);
            if ok_boundary
                && let Some(close) = find_delimiter(bytes, i + 3, end, &delim)
                && (b == b'*' || is_underscore_close_ok(bytes, close + 3, end))
            {
                flush_plain(&mut spans, plain_start, i, base);
                spans.push(StyledSpan {
                    range: i..(i + 3),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                let inner_style = SpanStyle {
                    bold: true,
                    italic: true,
                    ..base
                };
                spans.extend(parse_inline(line, i + 3, close, inner_style));
                spans.push(StyledSpan {
                    range: close..(close + 3),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                i = close + 3;
                plain_start = i;
                continue;
            }
        }

        // Bold `**...**` or `__...__`
        if (b == b'*' || b == b'_') && i + 1 < end && bytes[i + 1] == b {
            let delim = [b, b];
            let ok_boundary = b == b'*' || is_underscore_open_ok(bytes, i, start);
            if ok_boundary
                && let Some(close) = find_delimiter(bytes, i + 2, end, &delim)
                && (b == b'*' || is_underscore_close_ok(bytes, close + 2, end))
            {
                flush_plain(&mut spans, plain_start, i, base);
                spans.push(StyledSpan {
                    range: i..(i + 2),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                let inner_style = SpanStyle { bold: true, ..base };
                spans.extend(parse_inline(line, i + 2, close, inner_style));
                spans.push(StyledSpan {
                    range: close..(close + 2),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                i = close + 2;
                plain_start = i;
                continue;
            }
        }

        // Italic `*...*` or `_..._`
        if b == b'*' || b == b'_' {
            let ok_boundary = b == b'*' || is_underscore_open_ok(bytes, i, start);
            if ok_boundary
                && i + 1 < end
                && bytes[i + 1] != b' '
                && bytes[i + 1] != b'\t'
                && let Some(close) = find_single_delimiter(bytes, i + 1, end, b)
                && (b == b'*' || is_underscore_close_ok(bytes, close + 1, end))
            {
                flush_plain(&mut spans, plain_start, i, base);
                spans.push(StyledSpan {
                    range: i..(i + 1),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                let inner_style = SpanStyle {
                    italic: true,
                    ..base
                };
                spans.extend(parse_inline(line, i + 1, close, inner_style));
                spans.push(StyledSpan {
                    range: close..(close + 1),
                    style: SpanStyle {
                        syntax: true,
                        ..base
                    },
                });
                i = close + 1;
                plain_start = i;
                continue;
            }
        }

        // Bare URL (`https://...` or `http://...`)
        if b == b'h'
            && (line[i..end].starts_with("https://") || line[i..end].starts_with("http://"))
        {
            let url_end = find_bare_url_end(line, i, end);
            if url_end > i + 8 {
                flush_plain(&mut spans, plain_start, i, base);
                spans.push(StyledSpan {
                    range: i..url_end,
                    style: SpanStyle {
                        link_label: true,
                        ..base
                    },
                });
                i = url_end;
                plain_start = i;
                continue;
            }
        }

        i = next_char_end(line, i);
    }

    flush_plain(&mut spans, plain_start, end, base);
    spans
}

fn next_char_end(s: &str, i: usize) -> usize {
    s[i..]
        .chars()
        .next()
        .map(|c| i + c.len_utf8())
        .unwrap_or(s.len())
}

fn is_underscore_open_ok(bytes: &[u8], i: usize, start: usize) -> bool {
    i == start || !bytes[i - 1].is_ascii_alphanumeric()
}

fn is_underscore_close_ok(bytes: &[u8], after_close: usize, end: usize) -> bool {
    after_close >= end || !bytes[after_close].is_ascii_alphanumeric()
}

fn find_closing_ticks(bytes: &[u8], from: usize, end: usize, tick_len: usize) -> Option<usize> {
    let mut i = from;
    while i < end {
        if bytes[i] == b'`' {
            let run = bytes[i..end].iter().take_while(|&&c| c == b'`').count();
            if run == tick_len {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn find_delimiter(bytes: &[u8], from: usize, end: usize, delim: &[u8]) -> Option<usize> {
    let dlen = delim.len();
    if from + dlen > end {
        return None;
    }
    let mut i = from;
    while i + dlen <= end {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let run = bytes[i..end].iter().take_while(|&&c| c == b'`').count();
            if let Some(c) = find_closing_ticks(bytes, i + run, end, run) {
                i = c + run;
                continue;
            }
        }
        if &bytes[i..i + dlen] == delim && i > from && bytes[i - 1] != b' ' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_single_delimiter(bytes: &[u8], from: usize, end: usize, ch: u8) -> Option<usize> {
    let mut i = from;
    while i < end {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let run = bytes[i..end].iter().take_while(|&&c| c == b'`').count();
            if let Some(c) = find_closing_ticks(bytes, i + run, end, run) {
                i = c + run;
                continue;
            }
        }
        // Skip doubled delimiters so `*foo **bar** baz*` finds the outer `*`.
        if bytes[i] == ch && i + 1 < end && bytes[i + 1] == ch {
            i += 2;
            continue;
        }
        if bytes[i] == ch && i > from && bytes[i - 1] != b' ' && bytes[i - 1] != b'\t' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_link(bytes: &[u8], open_bracket: usize, end: usize) -> Option<(usize, usize)> {
    let mut i = open_bracket + 1;
    let mut close_bracket = None;
    while i < end {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b']' {
            close_bracket = Some(i);
            break;
        }
        if bytes[i] == b'[' {
            return None;
        }
        i += 1;
    }
    let cb = close_bracket?;
    if cb + 1 >= end || bytes[cb + 1] != b'(' {
        return None;
    }
    let mut j = cb + 2;
    let mut depth = 1usize;
    while j < end {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'(' {
            depth += 1;
        } else if bytes[j] == b')' {
            depth -= 1;
            if depth == 0 {
                return Some((cb, j));
            }
        }
        j += 1;
    }
    None
}

fn find_bare_url_end(line: &str, start: usize, end: usize) -> usize {
    let mut i = start;
    // Parentheses inside a URL are kept while they balance, as in GFM, so
    // `https://en.wikipedia.org/wiki/Rust_(programming_language)` stays whole
    // but `(see https://example.com)` leaves out the closing one.
    let mut depth = 0usize;
    while i < end {
        let ch = line[i..end].chars().next().unwrap();
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'') {
            break;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            if depth == 0 {
                break;
            }
            depth -= 1;
        }
        i += ch.len_utf8();
    }
    // Trim trailing sentence punctuation.
    while i > start
        && matches!(
            line.as_bytes()[i - 1],
            b'.' | b',' | b';' | b':' | b'!' | b'?'
        )
    {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyzes_headings_and_outline() {
        let doc = analyze_document("# Title\n\n## Section Two ##\nBody");
        assert_eq!(doc.lines.len(), 4);
        assert_eq!(
            doc.lines[0].kind,
            BlockKind::Heading {
                level: 1,
                marker_len: 2
            }
        );
        assert_eq!(doc.outline.len(), 2);
        assert_eq!(doc.outline[0].title, "Title");
        assert_eq!(doc.outline[1].level, 2);
        assert_eq!(doc.outline[1].title, "Section Two");
        assert_eq!(doc.outline[1].line_index, 2);
    }

    #[test]
    fn tracks_fenced_code_blocks() {
        let doc = analyze_document("```rust\nlet x = 1;\n```\nafter");
        assert!(matches!(
            doc.lines[0].kind,
            BlockKind::CodeFence {
                is_opening: true,
                ..
            }
        ));
        assert_eq!(
            doc.lines[1].kind,
            BlockKind::CodeLine {
                lang: "rust".into()
            }
        );
        assert!(matches!(
            doc.lines[2].kind,
            BlockKind::CodeFence {
                is_opening: false,
                ..
            }
        ));
        assert_eq!(doc.lines[3].kind, BlockKind::Paragraph);
    }

    #[test]
    fn preserves_inline_syntax_markers_as_visible_spans() {
        let line = "Hello **bold** and `code` and [link](https://example.com)";
        let doc = analyze_document(line);
        let spans = &doc.lines[0].spans;
        // Verify spans are non-overlapping and in-bounds
        let mut prev_end = 0;
        for sp in spans {
            assert!(sp.range.start >= prev_end);
            assert!(sp.range.end <= line.len());
            prev_end = sp.range.end;
        }
        assert!(
            spans
                .iter()
                .any(|s| &line[s.range.clone()] == "**" && s.style.syntax)
        );
        assert!(
            spans
                .iter()
                .any(|s| &line[s.range.clone()] == "bold" && s.style.bold && !s.style.syntax)
        );
        assert!(
            spans
                .iter()
                .any(|s| &line[s.range.clone()] == "code" && s.style.code && !s.style.syntax)
        );
        assert!(
            spans
                .iter()
                .any(|s| &line[s.range.clone()] == "link" && s.style.link_label)
        );
        assert!(
            spans
                .iter()
                .any(|s| &line[s.range.clone()] == "https://example.com" && s.style.link_url)
        );
    }

    #[test]
    fn bare_urls_keep_balanced_parentheses() {
        let urls = |line: &str| -> Vec<String> {
            analyze_document(line).lines[0]
                .spans
                .iter()
                .filter(|s| s.style.link_label)
                .map(|s| line[s.range.clone()].to_string())
                .collect()
        };
        assert_eq!(
            urls("See https://en.wikipedia.org/wiki/Rust_(programming_language)."),
            ["https://en.wikipedia.org/wiki/Rust_(programming_language)"]
        );
        assert_eq!(
            urls("(see https://example.com/a)"),
            ["https://example.com/a"]
        );
        assert_eq!(
            urls("https://example.com/a_(b))"),
            ["https://example.com/a_(b)"]
        );
    }

    #[test]
    fn does_not_italicize_snake_case_identifiers() {
        let line = "foo_bar_baz";
        let doc = analyze_document(line);
        assert!(!doc.lines[0].spans.iter().any(|s| s.style.italic));
    }

    #[test]
    fn frontmatter_can_be_turned_off() {
        let text = "---\ntitle: Hello\n---\nBody";
        let doc = analyze_document(text);
        assert!(doc.frontmatter.is_some());
        assert_eq!(
            doc.lines[0].kind,
            BlockKind::FrontmatterFence { is_opening: true }
        );
        assert_eq!(
            analyze_document_with(text, AnalyzeOptions::default()).lines,
            doc.lines
        );

        let doc = analyze_document_with(text, AnalyzeOptions { frontmatter: false });
        assert!(doc.frontmatter.is_none());
        assert_eq!(doc.lines.len(), 4);
        assert_eq!(doc.lines[0].kind, BlockKind::ThematicBreak);
        assert_eq!(doc.lines[1].kind, BlockKind::Paragraph);
        assert_eq!(doc.lines[2].kind, BlockKind::ThematicBreak);
        assert_eq!(doc.lines[3].kind, BlockKind::Paragraph);
    }

    #[test]
    fn parses_task_lists_and_blockquotes() {
        let doc = analyze_document("- [x] Done\n- [ ] Todo\n> Quote");
        assert!(matches!(
            doc.lines[0].kind,
            BlockKind::TaskListItem { checked: true, .. }
        ));
        assert!(matches!(
            doc.lines[1].kind,
            BlockKind::TaskListItem { checked: false, .. }
        ));
        assert!(matches!(
            doc.lines[2].kind,
            BlockKind::Blockquote { depth: 1, .. }
        ));
    }
}
