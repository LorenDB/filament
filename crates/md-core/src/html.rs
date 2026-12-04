//! Markdown → HTML: the `text/html` part of outgoing email
//! ([`email_html`]), and a printable page for a document ([`document_html`]).
//!
//! Built on [`crate::syntax`]'s analysis, so the HTML agrees with what the live
//! editor displays: the lines the editor styles as headings, quotes, list items
//! or table rows become those elements, and the characters it styles as bold,
//! code or links are rendered that way. The difference is that Markdown markers
//! are consumed instead of shown.

use crate::syntax::{
    AnalyzeOptions, AnalyzedLine, BlockKind, SpanStyle, analyze_document_with, inline_spans,
};
use std::ops::Range;

/// Blockquotes nested deeper than this show their remaining content as text.
const MAX_QUOTE_DEPTH: usize = 32;

const DIV_STYLE: &str = "font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;line-height:1.5";
const P_STYLE: &str = "margin:0 0 1em";
const HEADING_STYLES: [&str; 6] = [
    "margin:1em 0 0.5em;font-size:1.5em;line-height:1.25",
    "margin:1em 0 0.5em;font-size:1.3em;line-height:1.25",
    "margin:1em 0 0.5em;font-size:1.15em;line-height:1.25",
    "margin:1em 0 0.5em;font-size:1em;line-height:1.25",
    "margin:1em 0 0.5em;font-size:1em;line-height:1.25",
    "margin:1em 0 0.5em;font-size:1em;line-height:1.25",
];
const HR_STYLE: &str = "border:0;border-top:1px solid #c8c8c8;margin:1em 0";
// A mid gray stays legible on both light and dark backgrounds.
const QUOTE_STYLE: &str =
    "margin:0 0 1em;padding:0 0 0 12px;border-left:3px solid #c8c8c8;color:#737373";
// Translucent gray backgrounds tint either a light or a dark background
// without fixing the text color; clients without rgba() just show no tint.
const CODE_STYLE: &str = "font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,'Liberation Mono',monospace;font-size:0.92em;background-color:rgba(127,127,127,0.15);padding:1px 4px;border-radius:3px";
const PRE_STYLE: &str = "margin:0 0 1em;padding:10px 12px;border-radius:4px;background-color:rgba(127,127,127,0.1);font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,'Liberation Mono',monospace;font-size:0.92em;white-space:pre-wrap;overflow-wrap:break-word";
// `inherit` keeps <code>'s default bare `monospace` from shrinking the text.
const PRE_CODE_STYLE: &str = "font-family:inherit";
const LIST_STYLE: &str = "margin:0 0 1em;padding-left:1.6em";
const NESTED_LIST_STYLE: &str = "margin:0;padding-left:1.6em";
const TASK_ITEM_STYLE: &str = "list-style:none";
const DONE_TASK_STYLE: &str = "color:#808080;text-decoration:line-through";
const TABLE_STYLE: &str = "border-collapse:collapse;margin:0 0 1em";
const CELL_STYLE: &str = "border:1px solid #c8c8c8;padding:4px 8px";
const HEADER_CELL_STYLE: &str = "border:1px solid #c8c8c8;padding:4px 8px;background-color:rgba(127,127,127,0.1);font-weight:bold";

const IMG_STYLE: &str = "max-width:100%;height:auto";

const UNCHECKED_BOX: &str = "\u{2610} ";
const CHECKED_BOX: &str = "\u{2611} ";

/// HTML for the text/html part of an email written in Markdown: a fragment
/// (one outer `<div>`), inline styles only, every character of the source
/// either rendered or deliberately consumed as Markdown syntax.
///
/// The Markdown is analyzed without frontmatter, so a leading `---` is a rule.
/// Each source line break inside a paragraph is a `<br>`, as the composer
/// shows it. Raw HTML in the source is escaped, never passed through, links
/// only keep `http`, `https` and `mailto` targets, and images become links.
pub fn email_html(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len() * 2 + 256);
    out.push_str("<div style=\"");
    out.push_str(DIV_STYLE);
    out.push_str("\">");
    render_blocks(markdown, 0, Ctx::EMAIL, &mut out);
    out.push_str("</div>");
    out
}

/// A Markdown document as a standalone HTML page, for printing or export:
/// the same elements and inline styles as [`email_html`], except that the
/// frontmatter is left out and images with a local source (a relative path,
/// `file:` or `data:`) are shown, resolved against the page's base URL.
/// Remote images stay links, so the page never needs the network. The page
/// sets no fonts or colors beyond the inline styles: those are up to the
/// stylesheet it is shown with.
pub fn document_html(markdown: &str, title: &str) -> String {
    let mut out = String::with_capacity(markdown.len() * 2 + 256);
    out.push_str("<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>");
    escape_text(title, &mut out);
    out.push_str("</title></head><body>\n");
    render_blocks(markdown, 0, Ctx::DOCUMENT, &mut out);
    out.push_str("</body></html>\n");
    out
}

/// What the HTML is rendered for.
#[derive(Debug, Clone, Copy)]
struct Ctx {
    /// A document ([`document_html`]) rather than an email.
    document: bool,
}

impl Ctx {
    const EMAIL: Self = Self { document: false };
    const DOCUMENT: Self = Self { document: true };
}

/// Renders `text` as a sequence of blocks. `depth` counts enclosing blockquotes.
fn render_blocks(text: &str, depth: usize, ctx: Ctx, out: &mut String) {
    let frontmatter = ctx.document && depth == 0;
    let doc = analyze_document_with(text, AnalyzeOptions { frontmatter });
    let lines = &doc.lines;
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        let raw = line_text(text, line);
        i = match &line.kind {
            BlockKind::CodeFence {
                is_opening: true, ..
            } => render_code_block(text, lines, i, out),
            // The analyzer only closes fences it opened, so this is never
            // reached in practice; a stray closing fence renders nothing.
            BlockKind::CodeFence {
                is_opening: false, ..
            } => i + 1,
            BlockKind::Heading { level, marker_len } => {
                render_heading(*level, &raw[*marker_len..], ctx, out);
                i + 1
            }
            BlockKind::ThematicBreak => {
                out.push_str("<hr style=\"");
                out.push_str(HR_STYLE);
                out.push_str("\">\n");
                i + 1
            }
            BlockKind::Blockquote { .. } => render_blockquote(text, lines, i, depth, ctx, out),
            BlockKind::ListItem { .. } | BlockKind::TaskListItem { .. } => {
                render_list(text, lines, i, ctx, out)
            }
            BlockKind::TableRow { .. } => render_table(text, lines, i, ctx, out),
            // A document's frontmatter is metadata, not part of its text.
            BlockKind::FrontmatterFence { .. } | BlockKind::FrontmatterLine if ctx.document => {
                i + 1
            }
            BlockKind::Paragraph
            | BlockKind::FrontmatterFence { .. }
            | BlockKind::FrontmatterLine
            | BlockKind::CodeLine { .. } => {
                if raw.trim().is_empty() {
                    i + 1
                } else {
                    render_paragraph(text, lines, i, ctx, out)
                }
            }
        };
    }
}

fn line_text<'a>(text: &'a str, line: &AnalyzedLine) -> &'a str {
    &text[line.byte_range.clone()]
}

/// Lines rendered as paragraph text (frontmatter and stray code lines can't
/// occur with frontmatter off, but are shown as text if they do).
fn is_text_line(line: &AnalyzedLine) -> bool {
    matches!(
        line.kind,
        BlockKind::Paragraph
            | BlockKind::FrontmatterFence { .. }
            | BlockKind::FrontmatterLine
            | BlockKind::CodeLine { .. }
    )
}

fn is_blank(text: &str, line: &AnalyzedLine) -> bool {
    is_text_line(line) && line_text(text, line).trim().is_empty()
}

/// Consecutive non-blank text lines form one paragraph, one line per `<br>`.
fn render_paragraph(
    text: &str,
    lines: &[AnalyzedLine],
    start: usize,
    ctx: Ctx,
    out: &mut String,
) -> usize {
    out.push_str("<p style=\"");
    out.push_str(P_STYLE);
    out.push_str("\">");
    let mut i = start;
    while i < lines.len() && is_text_line(&lines[i]) && !is_blank(text, &lines[i]) {
        if i > start {
            out.push_str("<br>\n");
        }
        render_inline(line_text(text, &lines[i]).trim(), ctx, out);
        i += 1;
    }
    out.push_str("</p>\n");
    i
}

fn render_heading(level: u8, content: &str, ctx: Ctx, out: &mut String) {
    let level = level.clamp(1, 6);
    let digit = char::from(b'0' + level);
    out.push_str("<h");
    out.push(digit);
    out.push_str(" style=\"");
    out.push_str(HEADING_STYLES[usize::from(level) - 1]);
    out.push_str("\">");
    render_inline(strip_closing_hashes(content), ctx, out);
    out.push_str("</h");
    out.push(digit);
    out.push_str(">\n");
}

/// Removes an ATX heading's optional closing `#` run, which must be preceded
/// by a space or tab (or be the whole content).
fn strip_closing_hashes(content: &str) -> &str {
    let trimmed = content.trim();
    let without = trimmed.trim_end_matches('#');
    if without.len() == trimmed.len() {
        trimmed
    } else if without.is_empty() {
        ""
    } else if without.ends_with([' ', '\t']) {
        without.trim_end()
    } else {
        trimmed
    }
}

/// A fenced code block from its opening fence through the closing fence (or
/// the end of the document): the raw lines, escaped, without inline parsing.
fn render_code_block(text: &str, lines: &[AnalyzedLine], start: usize, out: &mut String) -> usize {
    // Content lines lose up to as many leading spaces as the fence has, so
    // a fence indented inside a list doesn't indent its code.
    let fence_indent = line_text(text, &lines[start])
        .bytes()
        .take_while(|&b| b == b' ')
        .count();
    out.push_str("<pre style=\"");
    out.push_str(PRE_STYLE);
    out.push_str("\"><code style=\"");
    out.push_str(PRE_CODE_STYLE);
    out.push_str("\">");
    let mut i = start + 1;
    let mut first = true;
    while i < lines.len() {
        match lines[i].kind {
            BlockKind::CodeLine { .. } => {
                if !first {
                    out.push('\n');
                }
                first = false;
                let raw = line_text(text, &lines[i]);
                let raw = raw.strip_suffix('\r').unwrap_or(raw);
                let strip = raw
                    .bytes()
                    .take(fence_indent)
                    .take_while(|&b| b == b' ')
                    .count();
                escape_text(&raw[strip..], out);
                i += 1;
            }
            BlockKind::CodeFence {
                is_opening: false, ..
            } => {
                i += 1;
                break;
            }
            _ => break,
        }
    }
    out.push_str("</code></pre>\n");
    i
}

/// A run of quoted lines loses one level of `>` and is rendered recursively
/// inside a `<blockquote>`, so `> >` nests and `> - item` is a quoted list.
fn render_blockquote(
    text: &str,
    lines: &[AnalyzedLine],
    start: usize,
    depth: usize,
    ctx: Ctx,
    out: &mut String,
) -> usize {
    let mut inner = String::new();
    let mut i = start;
    while i < lines.len() && matches!(lines[i].kind, BlockKind::Blockquote { .. }) {
        if i > start {
            inner.push('\n');
        }
        inner.push_str(strip_quote_level(line_text(text, &lines[i])));
        i += 1;
    }
    out.push_str("<blockquote style=\"");
    out.push_str(QUOTE_STYLE);
    out.push_str("\">\n");
    if depth + 1 >= MAX_QUOTE_DEPTH {
        render_plain_text(&inner, out);
    } else {
        render_blocks(&inner, depth + 1, ctx, out);
    }
    out.push_str("</blockquote>\n");
    i
}

/// Strips up to three leading spaces, one `>`, and one space or tab after it.
fn strip_quote_level(line: &str) -> &str {
    let rest = line.trim_start_matches([' ', '\t']);
    match rest.strip_prefix('>') {
        Some(rest) => rest.strip_prefix([' ', '\t']).unwrap_or(rest),
        None => line,
    }
}

/// `text` as escaped paragraphs without any Markdown interpretation.
fn render_plain_text(text: &str, out: &mut String) {
    let mut in_paragraph = false;
    for line in text.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            if in_paragraph {
                out.push_str("</p>\n");
                in_paragraph = false;
            }
            continue;
        }
        if in_paragraph {
            out.push_str("<br>\n");
        } else {
            out.push_str("<p style=\"");
            out.push_str(P_STYLE);
            out.push_str("\">");
            in_paragraph = true;
        }
        escape_text(line, out);
    }
    if in_paragraph {
        out.push_str("</p>\n");
    }
}

/// One open `<ul>`/`<ol>`; its current `<li>` is always open too.
struct ListLevel {
    /// Indent of the level's current item.
    indent: usize,
    ordered: bool,
}

/// List items (with their continuation lines and indented code blocks) from
/// `start` on, nested by indent. Blank lines are skipped while another item
/// or indented content follows them.
fn render_list(
    text: &str,
    lines: &[AnalyzedLine],
    start: usize,
    ctx: Ctx,
    out: &mut String,
) -> usize {
    let mut stack: Vec<ListLevel> = Vec::new();
    let mut i = start;
    let mut after_blank = false;
    // The current item's last content was a code block, which already breaks
    // the line.
    let mut after_block = false;
    while i < lines.len() {
        let line = &lines[i];
        let raw = line_text(text, line);
        match &line.kind {
            BlockKind::ListItem {
                indent,
                marker_range,
                ordered,
            } => {
                let number = if *ordered {
                    ordered_start(&raw[marker_range.clone()])
                } else {
                    1
                };
                open_item(&mut stack, *indent, *ordered, number, None, out);
                render_inline(raw[marker_range.end..].trim(), ctx, out);
            }
            BlockKind::TaskListItem {
                indent,
                check_range,
                checked,
                ..
            } => {
                open_item(&mut stack, *indent, false, 1, Some(TASK_ITEM_STYLE), out);
                let content = raw[(check_range.end + 1).min(raw.len())..].trim();
                if *checked {
                    out.push_str(CHECKED_BOX);
                    if !content.is_empty() {
                        out.push_str("<span style=\"");
                        out.push_str(DONE_TASK_STYLE);
                        out.push_str("\">");
                        render_inline(content, ctx, out);
                        out.push_str("</span>");
                    }
                } else {
                    out.push_str(UNCHECKED_BOX);
                    render_inline(content, ctx, out);
                }
            }
            _ if is_blank(text, line) => {
                let mut next = i + 1;
                while next < lines.len() && is_blank(text, &lines[next]) {
                    next += 1;
                }
                let continues = lines.get(next).is_some_and(|next_line| {
                    is_list_item(next_line)
                        || is_continuation(text, next_line)
                        || is_indented_fence(text, next_line)
                });
                if !continues {
                    break;
                }
                after_blank = true;
                i = next;
                continue;
            }
            _ if is_continuation(text, line) => {
                // A continuation after a blank line starts a new paragraph of
                // the item; leave a visible gap as the source does.
                if !after_block {
                    out.push_str(if after_blank { "<br><br>\n" } else { "<br>\n" });
                }
                render_inline(raw.trim(), ctx, out);
            }
            _ if is_indented_fence(text, line) => {
                // The analyzer sees a fence under an item as a code block of
                // its own; keep it inside the item it is indented under.
                i = render_code_block(text, lines, i, out);
                after_blank = false;
                after_block = true;
                continue;
            }
            _ => break,
        }
        after_blank = false;
        after_block = false;
        i += 1;
    }
    while let Some(level) = stack.pop() {
        out.push_str("</li>\n");
        close_list(level.ordered, out);
    }
    i
}

fn is_list_item(line: &AnalyzedLine) -> bool {
    matches!(
        line.kind,
        BlockKind::ListItem { .. } | BlockKind::TaskListItem { .. }
    )
}

/// A non-blank text line indented by at least two columns continues the
/// current list item.
fn is_continuation(text: &str, line: &AnalyzedLine) -> bool {
    is_text_line(line) && !is_blank(text, line) && indent_columns(line_text(text, line)) >= 2
}

/// An opening code fence indented by at least two columns, which belongs to
/// the list item above it.
fn is_indented_fence(text: &str, line: &AnalyzedLine) -> bool {
    matches!(
        line.kind,
        BlockKind::CodeFence {
            is_opening: true,
            ..
        }
    ) && indent_columns(line_text(text, line)) >= 2
}

/// Leading whitespace width, counting a tab as four columns.
fn indent_columns(line: &str) -> usize {
    let mut columns = 0;
    for b in line.bytes() {
        match b {
            b' ' => columns += 1,
            b'\t' => columns += 4,
            _ => break,
        }
    }
    columns
}

/// The number of an ordered list marker such as `3. ` or `12) `.
fn ordered_start(marker: &str) -> u64 {
    marker
        .trim()
        .trim_end_matches(['.', ')'])
        .parse()
        .unwrap_or(1)
}

/// Opens an `<li>` for an item at `indent`: deeper than the current item
/// nests a list inside it, shallower closes nested lists back out, and a
/// switch between bullets and numbers at one level starts a new list.
fn open_item(
    stack: &mut Vec<ListLevel>,
    indent: usize,
    ordered: bool,
    number: u64,
    li_style: Option<&str>,
    out: &mut String,
) {
    while stack.len() > 1 && indent <= stack[stack.len() - 2].indent {
        let level = stack.pop().expect("stack has two levels");
        out.push_str("</li>\n");
        close_list(level.ordered, out);
    }
    let nested = stack.len() > 1;
    match stack.last_mut() {
        Some(top) if indent <= top.indent => {
            out.push_str("</li>\n");
            if top.ordered != ordered {
                close_list(top.ordered, out);
                open_list(ordered, number, nested, out);
                top.ordered = ordered;
            }
            top.indent = indent;
        }
        _ => {
            open_list(ordered, number, !stack.is_empty(), out);
            stack.push(ListLevel { indent, ordered });
        }
    }
    out.push_str("<li");
    if let Some(style) = li_style {
        out.push_str(" style=\"");
        out.push_str(style);
        out.push('"');
    }
    out.push('>');
}

fn open_list(ordered: bool, number: u64, nested: bool, out: &mut String) {
    out.push_str(if ordered { "<ol" } else { "<ul" });
    if ordered && number != 1 {
        out.push_str(" start=\"");
        out.push_str(&number.to_string());
        out.push('"');
    }
    out.push_str(" style=\"");
    out.push_str(if nested {
        NESTED_LIST_STYLE
    } else {
        LIST_STYLE
    });
    out.push_str("\">\n");
}

fn close_list(ordered: bool, out: &mut String) {
    out.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
}

/// A run of table rows. A separator as the second row makes the first row a
/// header and sets column alignment; separators anywhere else are skipped.
fn render_table(
    text: &str,
    lines: &[AnalyzedLine],
    start: usize,
    ctx: Ctx,
    out: &mut String,
) -> usize {
    let mut rows: Vec<(&str, bool)> = Vec::new();
    let mut i = start;
    while let Some(line) = lines.get(i) {
        let BlockKind::TableRow { is_separator } = line.kind else {
            break;
        };
        rows.push((line_text(text, line), is_separator));
        i += 1;
    }

    let has_header = rows.len() >= 2 && !rows[0].1 && rows[1].1;
    let (header, alignments) = if has_header {
        let alignments: Vec<_> = split_cells(rows[1].0)
            .into_iter()
            .map(column_alignment)
            .collect();
        (Some(split_cells(rows[0].0)), alignments)
    } else {
        (None, Vec::new())
    };
    let body: Vec<Vec<&str>> = rows
        .iter()
        .skip(if has_header { 2 } else { 0 })
        .filter(|(_, is_separator)| !is_separator)
        .map(|(row, _)| split_cells(row))
        .collect();
    let columns = header.iter().chain(&body).map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return i;
    }

    out.push_str("<table style=\"");
    out.push_str(TABLE_STYLE);
    out.push_str("\">\n");
    if let Some(header) = &header {
        render_table_row(header, columns, &alignments, true, ctx, out);
    }
    for row in &body {
        render_table_row(row, columns, &alignments, false, ctx, out);
    }
    out.push_str("</table>\n");
    i
}

/// Renders one row, padded with empty cells to `columns`.
fn render_table_row(
    cells: &[&str],
    columns: usize,
    alignments: &[Option<&str>],
    header: bool,
    ctx: Ctx,
    out: &mut String,
) {
    let tag = if header { "th" } else { "td" };
    out.push_str("<tr>");
    for column in 0..columns {
        out.push('<');
        out.push_str(tag);
        out.push_str(" style=\"");
        out.push_str(if header {
            HEADER_CELL_STYLE
        } else {
            CELL_STYLE
        });
        match alignments.get(column).copied().flatten() {
            Some(align) => {
                out.push_str(";text-align:");
                out.push_str(align);
            }
            // Header cells would otherwise be centered.
            None if header => out.push_str(";text-align:left"),
            None => {}
        }
        out.push_str("\">");
        if let Some(cell) = cells.get(column) {
            render_inline(cell.trim(), ctx, out);
        }
        out.push_str("</");
        out.push_str(tag);
        out.push('>');
    }
    out.push_str("</tr>\n");
}

/// Splits a table row on pipes that are neither backslash-escaped nor inside
/// a code span, dropping the empty cells outside the outer pipes.
fn split_cells(row: &str) -> Vec<&str> {
    let row = row.trim();
    let bytes = row.as_bytes();
    let mut cells = Vec::new();
    let mut cell_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => {
                let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                i = closing_tick_run(bytes, i + run, run).map_or(i + run, |close| close + run);
            }
            b'|' => {
                cells.push(&row[cell_start..i]);
                cell_start = i + 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    cells.push(&row[cell_start.min(row.len())..]);
    if cells.len() > 1 && cells[0].is_empty() {
        cells.remove(0);
    }
    if cells.len() > 1 && cells.last().is_some_and(|cell| cell.is_empty()) {
        cells.pop();
    }
    cells
}

/// Start of the next run of exactly `len` backticks at or after `from`.
fn closing_tick_run(bytes: &[u8], from: usize, len: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if run == len {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

/// `text-align` for a separator cell: `:--` left, `:-:` center, `--:` right.
fn column_alignment(cell: &str) -> Option<&'static str> {
    let cell = cell.trim();
    let left = cell.starts_with(':');
    let right = cell.len() > 1 && cell.ends_with(':');
    match (left, right) {
        (true, true) => Some("center"),
        (true, false) => Some("left"),
        (false, true) => Some("right"),
        (false, false) => None,
    }
}

/// An inline element, in nesting order from outermost to innermost.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Tag {
    Link(String),
    Strong,
    Em,
    Strike,
    Code,
}

/// A piece of inline text and the elements it is wrapped in.
struct Run {
    tags: Vec<Tag>,
    text: String,
    /// The source of an image shown in place of `text`, which becomes its
    /// alternative text.
    image: Option<String>,
}

fn tags_for(style: &SpanStyle, href: Option<String>) -> Vec<Tag> {
    let mut tags = Vec::new();
    if let Some(href) = href {
        tags.push(Tag::Link(href));
    }
    if style.bold {
        tags.push(Tag::Strong);
    }
    if style.italic {
        tags.push(Tag::Em);
    }
    if style.strike {
        tags.push(Tag::Strike);
    }
    if style.code {
        tags.push(Tag::Code);
    }
    tags
}

/// Renders a fragment of inline Markdown using md-core's inline spans:
/// syntax markers are dropped, the rest is wrapped in the matching elements.
fn render_inline(text: &str, ctx: Ctx, out: &mut String) {
    let segments = inline_segments(text);
    let mut runs: Vec<Run> = Vec::new();
    let mut k = 0;
    while k < segments.len() {
        let (range, style) = &segments[k];
        let piece = &text[range.clone()];
        if style.syntax && !style.link_url && (piece == "[" || piece == "![") {
            if let Some((run, next)) = link_run(text, &segments, k, ctx) {
                runs.push(run);
                k = next;
                continue;
            }
        } else if style.link_label {
            // A label outside `[...](...)` is a bare URL.
            let href = allowed_href(piece).then(|| piece.to_string());
            runs.push(Run {
                tags: tags_for(style, href),
                text: piece.to_string(),
                image: None,
            });
        } else if style.code && !style.syntax {
            runs.push(Run {
                tags: tags_for(style, None),
                text: strip_code_padding(piece).to_string(),
                image: None,
            });
        } else if !style.syntax {
            runs.push(Run {
                tags: tags_for(style, None),
                text: piece.to_string(),
                image: None,
            });
        }
        k += 1;
    }
    emit_runs(&runs, out);
}

/// `text` covered completely by consecutive segments: md-core's inline spans
/// plus unstyled gaps between them.
fn inline_segments(text: &str) -> Vec<(Range<usize>, SpanStyle)> {
    let mut segments = Vec::new();
    let mut pos = 0;
    for span in inline_spans(text) {
        if span.range.start > pos {
            segments.push((pos..span.range.start, SpanStyle::default()));
        }
        pos = pos.max(span.range.end);
        segments.push((span.range, span.style));
    }
    if pos < text.len() {
        segments.push((pos..text.len(), SpanStyle::default()));
    }
    segments
}

/// A link or image starting at the `[`/`![` segment `open`: segments
/// `[`, label?, `](`, url?, `)`. Images become links to the image, so
/// outgoing mail never embeds remote content; in a document, images with a
/// local source are shown. Returns the run and the index of the segment
/// after the link.
fn link_run(
    text: &str,
    segments: &[(Range<usize>, SpanStyle)],
    open: usize,
    ctx: Ctx,
) -> Option<(Run, usize)> {
    let style = segments[open].1;
    let is_image = &text[segments[open].0.clone()] == "![";
    let mut k = open + 1;
    let mut label = None;
    if let Some((range, s)) = segments.get(k)
        && s.link_label
    {
        label = Some(&text[range.clone()]);
        k += 1;
    }
    let (range, s) = segments.get(k)?;
    if !s.syntax || &text[range.clone()] != "](" {
        return None;
    }
    k += 1;
    let mut url = None;
    if let Some((range, s)) = segments.get(k)
        && s.link_url
    {
        url = Some(link_destination(&text[range.clone()]));
        k += 1;
    }
    let (range, s) = segments.get(k)?;
    if !s.syntax || &text[range.clone()] != ")" {
        return None;
    }
    k += 1;

    let label = label.map(unescape_backslashes).unwrap_or_default();
    if is_image
        && ctx.document
        && let Some(src) = url.as_deref().filter(|url| local_source(url))
    {
        return Some((
            Run {
                tags: tags_for(&style, None),
                text: label,
                image: Some(src.to_string()),
            },
            k,
        ));
    }
    let href = url.clone().filter(|url| allowed_href(url));
    // With an empty label, show the destination rather than nothing.
    let text = if label.is_empty() {
        url.unwrap_or_default()
    } else {
        label
    };
    Some((
        Run {
            tags: tags_for(&style, href),
            text,
            image: None,
        },
        k,
    ))
}

/// Whether an image source is on this machine: a relative path, a `file:`
/// URL, a `data:` URL or a Windows drive path.
fn local_source(url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    let scheme = url
        .split_once(':')
        .map(|(scheme, _)| scheme)
        .filter(|scheme| {
            scheme
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        });
    match scheme {
        None => true,
        Some(scheme) => {
            scheme.len() == 1
                || scheme.eq_ignore_ascii_case("file")
                || scheme.eq_ignore_ascii_case("data")
        }
    }
}

/// The destination of `[label](url "title")` or `[label](<url>)`.
fn link_destination(raw: &str) -> String {
    let raw = raw.trim();
    let destination = match raw.strip_prefix('<').and_then(|rest| rest.split_once('>')) {
        Some((inside, _)) => inside,
        None => raw.split(char::is_whitespace).next().unwrap_or(""),
    };
    unescape_backslashes(destination).replace(' ', "%20")
}

/// Whether `url` may become an `href`: only `http`, `https` and `mailto`.
fn allowed_href(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        ["http", "https", "mailto"]
            .iter()
            .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
    })
}

/// Drops the backslash of each backslash escape (`\]` → `]`).
fn unescape_backslashes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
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

/// A code span drops one space of padding on each side (`` ` `` ` `` → `` ` ``).
fn strip_code_padding(code: &str) -> &str {
    if code.len() >= 2 && code.starts_with(' ') && code.ends_with(' ') && !code.trim().is_empty() {
        &code[1..code.len() - 1]
    } else {
        code
    }
}

/// Writes `runs`, keeping elements open across runs that share them so
/// adjacent text with the same formatting shares one element.
fn emit_runs(runs: &[Run], out: &mut String) {
    let mut open: Vec<&Tag> = Vec::new();
    for run in runs {
        if run.text.is_empty() && run.image.is_none() {
            continue;
        }
        let shared = open
            .iter()
            .zip(&run.tags)
            .take_while(|(open, wanted)| **open == *wanted)
            .count();
        while open.len() > shared {
            close_tag(open.pop().expect("open is longer than shared"), out);
        }
        for tag in &run.tags[shared..] {
            open_tag(tag, out);
            open.push(tag);
        }
        match &run.image {
            Some(src) => {
                out.push_str("<img src=\"");
                escape_attr(src, out);
                out.push_str("\" alt=\"");
                escape_attr(&run.text, out);
                out.push_str("\" style=\"");
                out.push_str(IMG_STYLE);
                out.push_str("\">");
            }
            None => escape_text(&run.text, out),
        }
    }
    while let Some(tag) = open.pop() {
        close_tag(tag, out);
    }
}

fn open_tag(tag: &Tag, out: &mut String) {
    match tag {
        Tag::Link(href) => {
            out.push_str("<a href=\"");
            escape_attr(href, out);
            out.push_str("\">");
        }
        Tag::Strong => out.push_str("<strong>"),
        Tag::Em => out.push_str("<em>"),
        Tag::Strike => out.push_str("<s>"),
        Tag::Code => {
            out.push_str("<code style=\"");
            out.push_str(CODE_STYLE);
            out.push_str("\">");
        }
    }
}

fn close_tag(tag: &Tag, out: &mut String) {
    out.push_str(match tag {
        Tag::Link(_) => "</a>",
        Tag::Strong => "</strong>",
        Tag::Em => "</em>",
        Tag::Strike => "</s>",
        Tag::Code => "</code>",
    });
}

fn escape_text(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

pub(crate) fn escape_attr(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '\'' => out.push_str("&#39;"),
            _ => escape_text(c.encode_utf8(&mut [0; 4]), out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `html` with every `style="..."` attribute removed, for assertions that
    /// shouldn't depend on the exact styles.
    fn bare(html: &str) -> String {
        let mut out = String::with_capacity(html.len());
        let mut rest = html;
        while let Some(start) = rest.find(" style=\"") {
            out.push_str(&rest[..start]);
            let after = &rest[start + " style=\"".len()..];
            let end = after.find('"').expect("style attribute is closed");
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        out
    }

    /// The inner HTML of the outer `<div>`, without styles.
    fn body(markdown: &str) -> String {
        let html = bare(&email_html(markdown));
        html.strip_prefix("<div>")
            .and_then(|html| html.strip_suffix("</div>"))
            .expect("one outer div")
            .to_string()
    }

    #[test]
    fn empty_message_is_an_empty_div() {
        let empty = format!("<div style=\"{DIV_STYLE}\"></div>");
        assert_eq!(email_html(""), empty);
        assert_eq!(email_html("  \n\t\n \n"), empty);
    }

    #[test]
    fn paragraph_lines_are_joined_with_line_breaks() {
        assert_eq!(
            body("Hello,\n  how are you?\n\nBye"),
            "<p>Hello,<br>\nhow are you?</p>\n<p>Bye</p>\n"
        );
        assert!(email_html("Hi").contains("<p style=\"margin:0 0 1em\">Hi</p>"));
    }

    #[test]
    fn headings_drop_markers_and_closing_hashes() {
        assert_eq!(body("# Title"), "<h1>Title</h1>\n");
        assert_eq!(body("## Section ##"), "<h2>Section</h2>\n");
        assert_eq!(body("### C#"), "<h3>C#</h3>\n");
        assert_eq!(body("###### *Six*"), "<h6><em>Six</em></h6>\n");
        assert!(email_html("# T").contains("<h1 style=\"margin:1em 0 0.5em;font-size:1.5em"));
    }

    #[test]
    fn thematic_breaks_and_setext_lookalikes() {
        assert_eq!(body("Text\n---"), "<p>Text</p>\n<hr>\n");
        assert_eq!(body("***"), "<hr>\n");
    }

    #[test]
    fn leading_dashes_are_a_rule_not_frontmatter() {
        assert_eq!(
            body("---\ntitle: Hello\n---\nBody"),
            "<hr>\n<p>title: Hello</p>\n<hr>\n<p>Body</p>\n"
        );
    }

    #[test]
    fn fenced_code_is_escaped_and_not_parsed() {
        assert_eq!(
            body("```rust\nlet x = a < b && **c**;\n\n  indented\n```\nafter"),
            "<pre><code>let x = a &lt; b &amp;&amp; **c**;\n\n  indented</code></pre>\n<p>after</p>\n"
        );
        // Unterminated fences run to the end of the message.
        assert_eq!(body("~~~\ncode"), "<pre><code>code</code></pre>\n");
        // Indented fences drop that indent from their lines.
        assert_eq!(
            body("  ```\n  one\n    two\n  ```"),
            "<pre><code>one\n  two</code></pre>\n"
        );
    }

    #[test]
    fn blockquotes_nest_and_hold_blocks() {
        assert_eq!(
            body("> one\n> two\n>\n> > deeper\n> - item"),
            "<blockquote>\n<p>one<br>\ntwo</p>\n<blockquote>\n<p>deeper</p>\n</blockquote>\n\
             <ul>\n<li>item</li>\n</ul>\n</blockquote>\n"
        );
        assert!(email_html("> q").contains("border-left:3px solid"));
    }

    #[test]
    fn deep_quotes_stop_nesting() {
        let markdown = format!("{} deep", ">".repeat(100));
        let html = body(&markdown);
        assert_eq!(html.matches("<blockquote>").count(), MAX_QUOTE_DEPTH);
        assert!(html.contains(&format!(
            "<p>{} deep</p>",
            "&gt;".repeat(100 - MAX_QUOTE_DEPTH)
        )));
    }

    #[test]
    fn realistic_reply() {
        let markdown =
            "Hi,\n\nThanks!\n\n-- \nSam\n\nOn Mon, Ann <ann@x.org> wrote:\n> hello\n> \n> > older";
        assert_eq!(
            body(markdown),
            "<p>Hi,</p>\n<p>Thanks!</p>\n<p>--<br>\nSam</p>\n\
             <p>On Mon, Ann &lt;ann@x.org&gt; wrote:</p>\n\
             <blockquote>\n<p>hello</p>\n<blockquote>\n<p>older</p>\n</blockquote>\n</blockquote>\n"
        );
    }

    #[test]
    fn simple_lists() {
        assert_eq!(
            body("- one\n- two\n\nafter"),
            "<ul>\n<li>one</li>\n<li>two</li>\n</ul>\n<p>after</p>\n"
        );
        assert_eq!(
            body("1. one\n2. two"),
            "<ol>\n<li>one</li>\n<li>two</li>\n</ol>\n"
        );
        assert_eq!(
            body("3) three\n4) four"),
            "<ol start=\"3\">\n<li>three</li>\n<li>four</li>\n</ol>\n"
        );
        assert!(email_html("- a").contains("<ul style=\"margin:0 0 1em;padding-left:1.6em\">"));
    }

    #[test]
    fn nested_lists() {
        assert_eq!(
            body("- a\n  - b\n    1. c\n  - d\n- e"),
            "<ul>\n<li>a<ul>\n<li>b<ol>\n<li>c</li>\n</ol>\n</li>\n<li>d</li>\n</ul>\n</li>\n\
             <li>e</li>\n</ul>\n"
        );
        // Nested lists have no margin of their own.
        let html = email_html("- a\n  - b");
        assert!(html.contains("<li>a<ul style=\"margin:0;padding-left:1.6em\">"));
        // A nested ordered list keeps its start number.
        assert_eq!(
            body("1. a\n   5. b\n   6. c"),
            "<ol>\n<li>a<ol start=\"5\">\n<li>b</li>\n<li>c</li>\n</ol>\n</li>\n</ol>\n"
        );
    }

    #[test]
    fn switching_bullets_to_numbers_starts_a_new_list() {
        assert_eq!(
            body("- a\n- b\n2. c\n3. d"),
            "<ul>\n<li>a</li>\n<li>b</li>\n</ul>\n<ol start=\"2\">\n<li>c</li>\n<li>d</li>\n</ol>\n"
        );
        // The same switch inside a nested level stays inside the parent item.
        assert_eq!(
            body("- a\n  - b\n  1. c"),
            "<ul>\n<li>a<ul>\n<li>b</li>\n</ul>\n<ol>\n<li>c</li>\n</ol>\n</li>\n</ul>\n"
        );
    }

    #[test]
    fn list_continuations_and_loose_lists() {
        assert_eq!(
            body("- first\n  more of first\n- second\n\n- third\n\n  later para\nafter"),
            "<ul>\n<li>first<br>\nmore of first</li>\n<li>second</li>\n<li>third<br><br>\n\
             later para</li>\n</ul>\n<p>after</p>\n"
        );
        // An unindented line ends the list.
        assert_eq!(
            body("- item\nnot item"),
            "<ul>\n<li>item</li>\n</ul>\n<p>not item</p>\n"
        );
        // So does a blank line followed by unindented text.
        assert_eq!(
            body("- item\n\n  \nnot item"),
            "<ul>\n<li>item</li>\n</ul>\n<p>not item</p>\n"
        );
    }

    #[test]
    fn indented_code_fences_stay_in_their_item() {
        assert_eq!(
            body("- item\n  ```\n  <code>\n  ```\n  after code\n\n  ```\n  more\n  ```\n- next"),
            "<ul>\n<li>item<pre><code>&lt;code&gt;</code></pre>\nafter code<pre><code>more</code></pre>\n\
             </li>\n<li>next</li>\n</ul>\n"
        );
        // An unindented fence ends the list.
        assert_eq!(
            body("- item\n```\ncode\n```"),
            "<ul>\n<li>item</li>\n</ul>\n<pre><code>code</code></pre>\n"
        );
    }

    #[test]
    fn task_items() {
        let html = email_html("- [ ] todo\n- [x] **done**\n- plain");
        assert_eq!(
            bare(&html),
            "<div><ul>\n<li>\u{2610} todo</li>\n<li>\u{2611} <span><strong>done</strong></span></li>\n\
             <li>plain</li>\n</ul>\n</div>"
        );
        assert!(html.contains("<li style=\"list-style:none\">\u{2610} todo</li>"));
        assert!(html.contains(
            "\u{2611} <span style=\"color:#808080;text-decoration:line-through\"><strong>done"
        ));
    }

    #[test]
    fn tables_with_header_and_alignment() {
        let markdown =
            "| Name | Qty | Note |\n|:-----|:---:|-----:|\n| `a|b` | 2 | x \\| y |\n| **z** | 3 |";
        assert_eq!(
            body(markdown),
            "<table>\n<tr><th>Name</th><th>Qty</th><th>Note</th></tr>\n\
             <tr><td><code>a|b</code></td><td>2</td><td>x | y</td></tr>\n\
             <tr><td><strong>z</strong></td><td>3</td><td></td></tr>\n</table>\n"
        );
        let html = email_html(markdown);
        assert!(html.contains(
            "background-color:rgba(127,127,127,0.1);font-weight:bold;text-align:left\">Name</th>"
        ));
        assert!(html.contains(";text-align:center\">Qty</th>"));
        assert!(html.contains(";text-align:right\">Note</th>"));
        assert!(html.contains("padding:4px 8px;text-align:center\">2</td>"));
    }

    #[test]
    fn tables_without_header() {
        assert_eq!(
            body("| a | b |\n| c | d |\n|---|---|\n| e | f |"),
            "<table>\n<tr><td>a</td><td>b</td></tr>\n<tr><td>c</td><td>d</td></tr>\n\
             <tr><td>e</td><td>f</td></tr>\n</table>\n"
        );
    }

    #[test]
    fn inline_formatting() {
        assert_eq!(
            body("**bold** *it* ***both*** ~~gone~~ `code` __b__ _i_"),
            "<p><strong>bold</strong> <em>it</em> <strong><em>both</em></strong> <s>gone</s> \
             <code>code</code> <strong>b</strong> <em>i</em></p>\n"
        );
        // Nested formatting shares the outer element.
        assert_eq!(
            body("**bold *and it* bold**"),
            "<p><strong>bold <em>and it</em> bold</strong></p>\n"
        );
        // Code spans drop one space of padding and keep their content literal.
        assert_eq!(body("`` `*x*` ``"), "<p><code>`*x*`</code></p>\n");
        assert!(email_html("`c`").contains("<code style=\"font-family:ui-monospace"));
        assert_eq!(body("snake_case_name"), "<p>snake_case_name</p>\n");
    }

    #[test]
    fn escapes_raw_html_and_entities() {
        assert_eq!(
            body("<script>alert(\"x\")</script> & &amp;"),
            "<p>&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &amp;amp;</p>\n"
        );
        assert_eq!(
            body("# <b>hi</b>\n- <i>x</i>"),
            "<h1>&lt;b&gt;hi&lt;/b&gt;</h1>\n<ul>\n<li>&lt;i&gt;x&lt;/i&gt;</li>\n</ul>\n"
        );
    }

    #[test]
    fn links() {
        assert_eq!(
            body("[Docs](https://example.com/a?b=1&c=2 \"Title\") and [mail](MAILTO:me@x.org)"),
            "<p><a href=\"https://example.com/a?b=1&amp;c=2\">Docs</a> and \
             <a href=\"MAILTO:me@x.org\">mail</a></p>\n"
        );
        assert_eq!(
            body("**[bold link](http://x.org)**"),
            "<p><a href=\"http://x.org\"><strong>bold link</strong></a></p>\n"
        );
        assert_eq!(
            body("[it's](<https://x.org/a b>)"),
            "<p><a href=\"https://x.org/a%20b\">it's</a></p>\n"
        );
        assert_eq!(
            body("[](https://x.org)"),
            "<p><a href=\"https://x.org\">https://x.org</a></p>\n"
        );
        assert!(body("[q](https://x.org/it's)").contains("href=\"https://x.org/it&#39;s\""));
    }

    #[test]
    fn unsafe_link_schemes_are_refused() {
        assert_eq!(body("[click](javascript:alert(1))"), "<p>click</p>\n");
        assert_eq!(body("[x](JavaScript:alert(1))"), "<p>x</p>\n");
        assert_eq!(body("[x](data:text/html,hi)"), "<p>x</p>\n");
        assert_eq!(body("[x](relative/page.html)"), "<p>x</p>\n");
        assert_eq!(
            body("[](javascript:alert(1))"),
            "<p>javascript:alert(1)</p>\n"
        );
    }

    #[test]
    fn bare_urls_become_links() {
        assert_eq!(
            body("See https://example.com/x?a=1&b=2. Thanks"),
            "<p>See <a href=\"https://example.com/x?a=1&amp;b=2\">https://example.com/x?a=1&amp;b=2</a>. \
             Thanks</p>\n"
        );
        assert_eq!(
            body("(https://en.wikipedia.org/wiki/Rust_(language))"),
            "<p>(<a href=\"https://en.wikipedia.org/wiki/Rust_(language)\">\
             https://en.wikipedia.org/wiki/Rust_(language)</a>)</p>\n"
        );
    }

    #[test]
    fn images_become_links() {
        assert_eq!(
            body("![A cat](https://x.org/cat.png)"),
            "<p><a href=\"https://x.org/cat.png\">A cat</a></p>\n"
        );
        assert!(!email_html("![a](https://x.org/a.png)").contains("<img"));
        assert_eq!(body("![x](javascript:alert(1))"), "<p>x</p>\n");
    }

    #[test]
    fn backslash_escapes_drop_the_backslash() {
        assert_eq!(
            body(r"\*not italic\* and \# and C:\path"),
            "<p>*not italic* and # and C:\\path</p>\n"
        );
        assert_eq!(
            body(r"[a\]b](https://x.org)"),
            "<p><a href=\"https://x.org\">a]b</a></p>\n"
        );
    }

    #[test]
    fn welcome_document_renders() {
        let html = email_html(crate::WELCOME_MARKDOWN);
        assert!(html.starts_with("<div style="));
        assert!(html.ends_with("</div>"));
        assert!(html.contains("<code style="));
        assert!(html.contains("<table"));
        assert!(html.contains("fn main() {"));
        assert!(
            html.contains("<a href=\"https://github.com/lorendb/filamentmail\">Filament Mail</a>")
        );
    }

    #[test]
    fn documents_leave_out_frontmatter_and_show_local_images() {
        let markdown = "---\ntitle: Notes\ndraft: true\n---\n# Notes\n\n\
                        ![Diagram](img/flow.png \"Flow\") and ![](https://x.org/a.png)\n\n\
                        ![inline](data:image/png;base64,AAAA)";
        let html = document_html(markdown, "Notes <draft>");
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<title>Notes &lt;draft&gt;</title>"));
        assert!(!html.contains("draft: true"));
        assert!(html.contains(
            "<img src=\"img/flow.png\" alt=\"Diagram\" style=\"max-width:100%;height:auto\">"
        ));
        // Remote images stay links, as in email.
        assert!(html.contains("<a href=\"https://x.org/a.png\">https://x.org/a.png</a>"));
        assert!(html.contains("<img src=\"data:image/png;base64,AAAA\" alt=\"inline\""));
        // Email keeps the leading rule and turns every image into a link.
        let email = email_html(markdown);
        assert!(email.contains("<hr"));
        assert!(!email.contains("<img"));
    }

    #[test]
    fn local_image_sources() {
        for local in [
            "a.png",
            "./img/a b.png",
            "../x.jpg",
            "file:///tmp/a.png",
            "data:image/png;base64,AA",
            "C:/pics/a.png",
        ] {
            assert!(local_source(local), "{local}");
        }
        for remote in [
            "https://x.org/a.png",
            "http://x",
            "javascript:alert(1)",
            "mailto:a@b",
            "",
        ] {
            assert!(!local_source(remote), "{remote}");
        }
    }
}
