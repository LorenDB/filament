//! Markdown → HTML: the `text/html` part of outgoing email
//! ([`email_html`]), and a printable page for a document ([`document_html`]).
//!
//! Built on [`crate::syntax`]'s analysis, so the HTML agrees with what the live
//! editor displays: the lines the editor styles as headings, quotes, list items
//! or table rows become those elements, and the characters it styles as bold,
//! code or links are rendered that way. The difference is that Markdown markers
//! are consumed instead of shown.
//!
//! Links are the inline ones (`[label](url)`), reference links and images
//! (`[label][ref]`, `[ref][]`, `[ref]`) through the document's link reference
//! definitions (which are not rendered themselves), bare URLs and autolinks
//! (`<https://…>`, `<me@example.org>`).

use crate::links::{
    Autolink, HeadingAnchors, LinkDefinition, ResolvedReference, anchor_fragment,
    definitions_and_lines, find_autolinks, quoted_title, resolve_references,
};
use crate::syntax::{
    AnalyzeOptions, AnalyzedLine, BlockKind, SpanStyle, StyledSpan, analyze_document_with,
    inline_spans,
};
use std::collections::{HashMap, HashSet};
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
/// A link to another document (a relative path) has no meaning for whoever
/// receives the mail, so it is shown as its text, like a link that is refused.
pub fn email_html(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len() * 2 + 256);
    out.push_str("<div style=\"");
    out.push_str(DIV_STYLE);
    out.push_str("\">");
    render_blocks(markdown, 0, Ctx::email(), &mut out);
    out.push_str("</div>");
    out
}

/// A Markdown document as a standalone HTML page, for printing or export:
/// the same elements and inline styles as [`email_html`], except that the
/// frontmatter is left out and images with a local source (a relative path,
/// `file:` or `data:`) are shown, resolved against the page's base URL.
/// Remote images stay links, so the page never needs the network. A relative
/// link to a Markdown file keeps its place and fragment but points at the
/// page that file is exported as (`other.md#setup` → `other.html#setup`), so
/// pages exported side by side link together. The page
/// sets no fonts or colors beyond the inline styles: those are up to the
/// stylesheet it is shown with.
pub fn document_html(markdown: &str, title: &str) -> String {
    document_html_with(markdown, title, true)
}

/// [`document_html`], with `frontmatter` saying whether a leading `+++` or
/// `---` block is frontmatter (left out) or ordinary Markdown, as the editor
/// analyzed the document.
pub fn document_html_with(markdown: &str, title: &str, frontmatter: bool) -> String {
    let mut out = String::with_capacity(markdown.len() * 2 + 256);
    out.push_str("<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>");
    escape_text(title, &mut out);
    out.push_str("</title></head><body>\n");
    let ctx = Ctx {
        frontmatter,
        ..Ctx::document()
    };
    render_blocks(markdown, 0, ctx, &mut out);
    out.push_str("</body></html>\n");
    out
}

/// What the HTML is rendered for.
#[derive(Debug, Clone, Copy)]
struct Ctx<'a> {
    /// A document ([`document_html`]) rather than an email.
    document: bool,
    /// A document's leading frontmatter block is recognized (and left out).
    frontmatter: bool,
    /// The document's link reference definitions, once known.
    defs: Option<&'a HashMap<String, LinkDefinition>>,
}

impl Ctx<'_> {
    fn email() -> Self {
        Self {
            document: false,
            frontmatter: false,
            defs: None,
        }
    }

    fn document() -> Self {
        Self {
            document: true,
            frontmatter: true,
            defs: None,
        }
    }
}

/// Renders `text` as a sequence of blocks. `depth` counts enclosing blockquotes.
fn render_blocks(text: &str, depth: usize, ctx: Ctx, out: &mut String) {
    let frontmatter = ctx.document && ctx.frontmatter && depth == 0;
    let doc = analyze_document_with(text, AnalyzeOptions { frontmatter });
    // The definitions are the whole document's: a quote's text is rendered
    // on its own, but its references point through them.
    let (defs, def_lines) = if depth == 0 {
        definitions_and_lines(&doc, text)
    } else {
        (HashMap::new(), HashSet::new())
    };
    let ctx = if depth == 0 {
        Ctx {
            defs: Some(&defs),
            ..ctx
        }
    } else {
        ctx
    };
    let lines = &doc.lines;
    // A document's headings carry the anchors that Edit's links to them use.
    // The outline lists the headings in order (those in quotes are not in it).
    let mut headings = doc.outline.iter();
    let mut anchors = HeadingAnchors::default();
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
                let id = (ctx.document && depth == 0)
                    .then(|| headings.next())
                    .flatten()
                    .map(|item| anchors.next(&item.title))
                    .filter(|id| !id.is_empty());
                render_heading(*level, id, &raw[*marker_len..], ctx, out);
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
            // A link reference definition is not text.
            BlockKind::Paragraph if def_lines.contains(&i) => i + 1,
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

fn render_heading(level: u8, id: Option<String>, content: &str, ctx: Ctx, out: &mut String) {
    let level = level.clamp(1, 6);
    let digit = char::from(b'0' + level);
    out.push_str("<h");
    out.push(digit);
    if let Some(id) = id {
        out.push_str(" id=\"");
        escape_attr(&id, out);
        out.push('"');
    }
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
    Link { href: String, title: Option<String> },
    Strong,
    Em,
    Strike,
    Code,
}

impl Tag {
    fn link(href: String, title: Option<String>) -> Self {
        Tag::Link { href, title }
    }
}

/// A piece of inline text and the elements it is wrapped in.
struct Run {
    tags: Vec<Tag>,
    text: String,
    /// The source and title of an image shown in place of `text`, which
    /// becomes its alternative text.
    image: Option<(String, Option<String>)>,
}

fn tags_for(style: &SpanStyle, link: Option<Tag>) -> Vec<Tag> {
    let mut tags = Vec::new();
    if let Some(link) = link {
        tags.push(link);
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

type Segments = Vec<(Range<usize>, SpanStyle)>;

/// A link the inline spans don't know: a reference through the document's
/// definitions, or an autolink.
struct Special<'a> {
    range: Range<usize>,
    kind: SpecialKind<'a>,
}

enum SpecialKind<'a> {
    Reference(ResolvedReference<'a>),
    Autolink(Autolink),
}

/// The references that the document defines and the autolinks that may be
/// links in `text`, in order and not overlapping. Anything else in them stays
/// text, as in CommonMark.
fn specials<'a>(text: &str, spans: &[StyledSpan], ctx: Ctx<'a>) -> Vec<Special<'a>> {
    let mut found: Vec<Special> = Vec::new();
    if let Some(defs) = ctx.defs {
        for r in resolve_references(text, spans, None, defs) {
            found.push(Special {
                range: r.range.clone(),
                kind: SpecialKind::Reference(r),
            });
        }
    }
    for a in find_autolinks(text, spans) {
        if allowed_href(&a.target) {
            found.push(Special {
                range: a.range.clone(),
                kind: SpecialKind::Autolink(a),
            });
        }
    }
    found.sort_by_key(|special| special.range.start);
    let mut end = 0;
    found.retain(|special| {
        let keep = special.range.start >= end;
        if keep {
            end = special.range.end;
        }
        keep
    });
    found
}

/// Renders a fragment of inline Markdown using md-core's inline spans:
/// syntax markers are dropped, the rest is wrapped in the matching elements.
fn render_inline(text: &str, ctx: Ctx, out: &mut String) {
    let spans = inline_spans(text);
    let specials = specials(text, &spans, ctx);
    let mut segments = inline_segments(text, &spans);
    if !specials.is_empty() {
        // A special starts and ends at segment boundaries, and so does the
        // text of a reference.
        let mut cuts = Vec::new();
        for special in &specials {
            cuts.extend([special.range.start, special.range.end]);
            if let SpecialKind::Reference(r) = &special.kind {
                cuts.extend([r.text.start, r.text.end]);
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        segments = split_segments(segments, &cuts);
    }
    let mut runs: Vec<Run> = Vec::new();
    collect_runs(text, &segments, 0..text.len(), &specials, ctx, &mut runs);
    emit_runs(&runs, out);
}

/// The runs of the segments within `range`, with `specials` (sorted, none
/// overlapping, each starting at a segment) rendered as links.
fn collect_runs(
    text: &str,
    segments: &[(Range<usize>, SpanStyle)],
    range: Range<usize>,
    specials: &[Special],
    ctx: Ctx,
    runs: &mut Vec<Run>,
) {
    let mut k = segments.partition_point(|(r, _)| r.end <= range.start);
    let mut next_special = 0;
    while k < segments.len() {
        let (seg, style) = &segments[k];
        if seg.start >= range.end {
            break;
        }
        while next_special < specials.len() && specials[next_special].range.start < seg.start {
            next_special += 1;
        }
        if let Some(special) = specials
            .get(next_special)
            .filter(|special| special.range.start == seg.start)
        {
            next_special += 1;
            special_runs(text, segments, special, style, ctx, runs);
            k = segments.partition_point(|(r, _)| r.start < special.range.end);
            continue;
        }
        let piece = &text[seg.clone()];
        if style.syntax && !style.link_url && (piece == "[" || piece == "![") {
            if let Some((run, next)) = link_run(text, segments, k, ctx) {
                runs.push(run);
                k = next;
                continue;
            }
        } else if style.link_label {
            // A label outside `[...](...)` is a bare URL.
            let href = allowed_href(piece).then(|| Tag::link(piece.to_string(), None));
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
}

/// The runs of a reference link or autolink that starts with a segment of
/// `style`.
fn special_runs(
    text: &str,
    segments: &[(Range<usize>, SpanStyle)],
    special: &Special,
    style: &SpanStyle,
    ctx: Ctx,
    runs: &mut Vec<Run>,
) {
    match &special.kind {
        SpecialKind::Autolink(a) => runs.push(Run {
            tags: tags_for(style, Some(Tag::link(a.target.clone(), None))),
            text: text[a.inner.clone()].to_string(),
            image: None,
        }),
        SpecialKind::Reference(r) => {
            let destination = r.definition.destination.replace(' ', "%20");
            let title = r.definition.title.clone();
            if r.image {
                let alt = unescape_backslashes(&text[r.text.clone()]);
                runs.push(image_or_link_run(
                    style,
                    true,
                    alt,
                    Some(destination),
                    title,
                    ctx,
                ));
                return;
            }
            // The text keeps its own formatting inside the link.
            let first = runs.len();
            collect_runs(text, segments, r.text.clone(), &[], ctx, runs);
            let link = href_for(&destination, ctx).map(|href| Tag::link(href, title));
            if runs.len() == first {
                // With an empty text, show the destination rather than nothing.
                runs.push(Run {
                    tags: tags_for(style, link),
                    text: destination,
                    image: None,
                });
            } else if let Some(link) = link {
                for run in &mut runs[first..] {
                    run.tags.insert(0, link.clone());
                }
            }
        }
    }
}

/// `text` covered completely by consecutive segments: md-core's inline spans
/// plus unstyled gaps between them.
fn inline_segments(text: &str, spans: &[StyledSpan]) -> Segments {
    let mut segments = Vec::new();
    let mut pos = 0;
    for span in spans {
        if span.range.start > pos {
            segments.push((pos..span.range.start, SpanStyle::default()));
        }
        pos = pos.max(span.range.end);
        segments.push((span.range.clone(), span.style));
    }
    if pos < text.len() {
        segments.push((pos..text.len(), SpanStyle::default()));
    }
    segments
}

/// `segments` with each one that a cut (sorted) falls inside split there.
fn split_segments(segments: Segments, cuts: &[usize]) -> Segments {
    let mut out = Vec::with_capacity(segments.len() + cuts.len());
    for (range, style) in segments {
        let mut start = range.start;
        let first = cuts.partition_point(|&cut| cut <= range.start);
        for &cut in cuts[first..].iter().take_while(|&&cut| cut < range.end) {
            out.push((start..cut, style));
            start = cut;
        }
        out.push((start..range.end, style));
    }
    out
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
    // A title, muted by the analysis, with blanks around it.
    let mut title = None;
    while let Some((range, s)) = segments.get(k)
        && !s.syntax
    {
        let piece = &text[range.clone()];
        if s.dim && title.is_none() {
            title = quoted_title(piece.trim()).map(|(title, _)| title);
        } else if !piece.trim().is_empty() {
            return None;
        }
        k += 1;
    }
    let (range, s) = segments.get(k)?;
    if !s.syntax || &text[range.clone()] != ")" {
        return None;
    }
    k += 1;

    let label = label.map(unescape_backslashes).unwrap_or_default();
    Some((
        image_or_link_run(&style, is_image, label, url, title, ctx),
        k,
    ))
}

/// The run for a link or image with `label` (its alternative text) and
/// destination `url`.
fn image_or_link_run(
    style: &SpanStyle,
    is_image: bool,
    label: String,
    url: Option<String>,
    title: Option<String>,
    ctx: Ctx,
) -> Run {
    if is_image
        && ctx.document
        && let Some(src) = url.as_deref().filter(|url| local_source(url))
    {
        return Run {
            tags: tags_for(style, None),
            text: label,
            image: Some((src.to_string(), title)),
        };
    }
    let link = url
        .as_deref()
        .and_then(|url| href_for(url, ctx))
        .map(|href| Tag::link(href, title));
    // With an empty label, show the destination rather than nothing.
    let text = if label.is_empty() {
        url.unwrap_or_default()
    } else {
        label
    };
    Run {
        tags: tags_for(style, link),
        text,
        image: None,
    }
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

/// The `href` for a link to `url`, if it may be one: `http`, `https` and
/// `mailto`, and in a document a relative link to a Markdown file.
fn href_for(url: &str, ctx: Ctx) -> Option<String> {
    if allowed_href(url) {
        Some(url.to_string())
    } else if ctx.document {
        document_href(url)
    } else {
        None
    }
}

/// The page a relative link to a Markdown document is exported as
/// (`notes/a.md#top` → `notes/a.html#top`), or a link to a heading of this
/// page (`#top`). Anything else is refused: an absolute path, another scheme
/// (a colon before the first `/`), and whitespace or control characters,
/// which browsers drop from a URL and so could hide a scheme.
fn document_href(url: &str) -> Option<String> {
    if url.is_empty()
        || url.starts_with('/')
        || url.contains(|c: char| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    // A heading's `id` is its lowercase anchor, so that is what is linked to;
    // a fragment no heading can be named is no link.
    if let Some(fragment) = url.strip_prefix('#') {
        return anchor_fragment(fragment).map(|anchor| format!("#{anchor}"));
    }
    let (path, rest) = url.split_at(url.find(['#', '?']).unwrap_or(url.len()));
    if path
        .split('/')
        .next()
        .is_some_and(|first| first.contains(':'))
    {
        return None;
    }
    let (stem, extension) = path.rsplit_once('.')?;
    let markdown = ["md", "markdown", "mdown"]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known));
    if !markdown || stem.is_empty() || stem.ends_with('/') {
        return None;
    }
    // The same anchor as in-page links: `other.md#Setup` → `other.html#setup`.
    match rest.strip_prefix('#').and_then(anchor_fragment) {
        Some(anchor) => Some(format!("{stem}.html#{anchor}")),
        None => Some(format!("{stem}.html{rest}")),
    }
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
            Some((src, title)) => {
                out.push_str("<img src=\"");
                escape_attr(src, out);
                out.push_str("\" alt=\"");
                escape_attr(&run.text, out);
                if let Some(title) = title {
                    out.push_str("\" title=\"");
                    escape_attr(title, out);
                }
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
        Tag::Link { href, title } => {
            out.push_str("<a href=\"");
            escape_attr(href, out);
            if let Some(title) = title {
                out.push_str("\" title=\"");
                escape_attr(title, out);
            }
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
        Tag::Link { .. } => "</a>",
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
             <p>On Mon, Ann <a href=\"mailto:ann@x.org\">ann@x.org</a> wrote:</p>\n\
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
            "<p><a href=\"https://example.com/a?b=1&amp;c=2\" title=\"Title\">Docs</a> and \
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
            "<img src=\"img/flow.png\" alt=\"Diagram\" title=\"Flow\" \
             style=\"max-width:100%;height:auto\">"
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
    fn documents_without_frontmatter_show_the_leading_block_as_text() {
        let markdown = "---\ntitle: Notes\n---\nBody\n";
        let html = document_html_with(markdown, "Notes", false);
        assert!(html.contains("<hr"));
        assert!(html.contains("title: Notes"));
        assert!(html.contains("Body"));
        assert!(!document_html_with(markdown, "Notes", true).contains("title: Notes"));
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

    /// The page body of a document, without styles.
    fn page(markdown: &str) -> String {
        let html = bare(&document_html(markdown, "T"));
        let start = html.find("<body>\n").expect("a body") + "<body>\n".len();
        html[start..html.len() - "</body></html>\n".len()].to_string()
    }

    #[test]
    fn reference_links_resolve_through_definitions() {
        let md = "See [the guide][guide], [guide][] and [Guide].\n\n\
                  [guide]: https://example.org/guide\n";
        let link = "<a href=\"https://example.org/guide\">";
        assert_eq!(
            body(md),
            format!(
                "<p>See {link}the guide</a>, {link}guide</a> and {link}Guide</a>.</p>\n\
                 "
            )
        );
        // The same in a document.
        assert_eq!(page(md), body(md));
    }

    #[test]
    fn definitions_come_before_or_after_and_the_first_wins() {
        let before = body("[a]: https://one.example\n[A]: https://two.example\n\nUse [a].");
        assert_eq!(
            before,
            "<p>Use <a href=\"https://one.example\">a</a>.</p>\n"
        );
        let after = body("Use [Label  One][].\n\n[label one]: https://x.example");
        assert_eq!(
            after,
            "<p>Use <a href=\"https://x.example\">Label  One</a>.</p>\n"
        );
    }

    #[test]
    fn definition_lines_are_not_rendered() {
        assert_eq!(body("[a]: https://x.example \"T\"\n"), "");
        assert_eq!(
            body("Hello\n\n[a]: https://x.example\n[b]: <my file.md> 'B'\n\nBye"),
            "<p>Hello</p>\n<p>Bye</p>\n"
        );
        // One that cannot interrupt a paragraph is text.
        assert_eq!(
            body("Hello\n[a]: https://x.example"),
            "<p>Hello<br>\n[a]: <a href=\"https://x.example\">https://x.example</a></p>\n"
        );
        // A footnote definition is not a link definition.
        assert_eq!(body("[^1]: Note\n"), "<p>[^1]: Note</p>\n");
    }

    #[test]
    fn titles_are_attributes_and_escaped() {
        assert_eq!(
            body("[a][r]\n\n[r]: https://x.example \"Say \\\"hi\\\" <b> & 'bye'\""),
            "<p><a href=\"https://x.example\" \
             title=\"Say &quot;hi&quot; &lt;b&gt; &amp; &#39;bye&#39;\">a</a></p>\n"
        );
        assert_eq!(
            body("[a][r]\n\n[r]: https://x.example (Paren)"),
            "<p><a href=\"https://x.example\" title=\"Paren\">a</a></p>\n"
        );
    }

    #[test]
    fn undefined_references_stay_literal() {
        assert_eq!(
            body("[a][missing] and [b] and [c][]"),
            "<p>[a][missing] and [b] and [c][]</p>\n"
        );
        assert_eq!(
            body("[a][missing] and [b]\n\n[b]: https://x.example"),
            "<p>[a][missing] and <a href=\"https://x.example\">b</a></p>\n"
        );
        // `[a]` defined, `[b]` not: the shortcut link is followed by the text.
        assert_eq!(
            body("[a][b]\n\n[a]: https://x.example"),
            "<p><a href=\"https://x.example\">a</a>[b]</p>\n"
        );
        assert_eq!(body("[x]\n\n[x]:"), "<p>[x]</p>\n<p>[x]:</p>\n");
    }

    #[test]
    fn definitions_in_code_are_ignored() {
        let md = "```\n[a]: https://fenced.example\n```\n\n`[c]: https://span.example`\n\nUse [a] and [c].";
        let html = body(md);
        assert!(!html.contains("href"), "{html}");
        assert!(html.contains("[a]: https://fenced.example"));
        assert!(html.ends_with("<p>Use [a] and [c].</p>\n"));
        // Nor does a reference in code resolve.
        assert_eq!(
            body("`[a]` and\n\n```\n[a]\n```\n\n[a]: https://x.example"),
            "<p><code>[a]</code> and</p>\n<pre><code>[a]</code></pre>\n"
        );
    }

    #[test]
    fn references_work_in_every_inline_place() {
        let md = "# Title [a]\n\n- item [a]\n- [ ] task [a]\n\n> quote [a]\n\n| h [a] |\n| --- |\n| c [a][a] |\n\n[a]: https://x.example\n";
        let html = body(md);
        assert_eq!(
            html.matches("<a href=\"https://x.example\">a</a>").count(),
            6,
            "{html}"
        );
        // The checkbox is not a reference even when `x` is defined.
        let task = body("- [x] done [x]\n\n[x]: https://x.example");
        assert!(task.contains("\u{2611} "), "{task}");
        assert_eq!(task.matches("<a ").count(), 1, "{task}");
    }

    #[test]
    fn reference_text_keeps_its_formatting() {
        assert_eq!(
            body("[**bold** and `code`][r], **[x][r]**\n\n[r]: https://x.example"),
            "<p><a href=\"https://x.example\"><strong>bold</strong> and \
             <code>code</code></a>, <a href=\"https://x.example\"><strong>x</strong></a></p>\n"
        );
        // A link in the text is the link, and the outer reference is not
        // (what is left of it is a shortcut reference of its own).
        assert_eq!(
            body("[see [inner](https://i.example)][r]\n\n[r]: https://x.example"),
            "<p>[see <a href=\"https://i.example\">inner</a>]<a href=\"https://x.example\">r</a></p>\n"
        );
        assert_eq!(
            body("[see https://i.example ][r]\n\n[r]: https://x.example"),
            "<p>[see <a href=\"https://i.example\">https://i.example</a> ]\
             <a href=\"https://x.example\">r</a></p>\n"
        );
    }

    #[test]
    fn reference_images() {
        let md = "![Diagram][d] and ![d][] and ![d]\n\n[d]: img/flow.png \"Flow\"\n";
        // A document shows its local images.
        let img = "<img src=\"img/flow.png\" alt=\"";
        let html = page(md);
        assert!(html.contains(&format!("{img}Diagram\"")), "{html}");
        assert!(html.contains(&format!("{img}d\"")), "{html}");
        assert_eq!(html.matches("<img").count(), 3);
        // An email never embeds one, and a relative path is not a link there.
        assert_eq!(body(md), "<p>Diagram and d and d</p>\n");
        let remote = "![Logo][l]\n\n[l]: https://x.example/logo.png \"Logo\"";
        assert_eq!(
            body(remote),
            "<p><a href=\"https://x.example/logo.png\" title=\"Logo\">Logo</a></p>\n"
        );
        assert_eq!(page(remote), body(remote));
        assert_eq!(body("![Logo][nope]"), "<p>![Logo][nope]</p>\n");
    }

    #[test]
    fn autolinks_become_links_without_their_brackets() {
        assert_eq!(
            body(
                "Write <someone@example.org>, <mailto:me@x.org> or see <https://x.example/a?b=1&c=2>."
            ),
            "<p>Write <a href=\"mailto:someone@example.org\">someone@example.org</a>, \
             <a href=\"mailto:me@x.org\">mailto:me@x.org</a> or see \
             <a href=\"https://x.example/a?b=1&amp;c=2\">https://x.example/a?b=1&amp;c=2</a>.</p>\n"
        );
        assert_eq!(
            body("<HTTP://EXAMPLE.COM/x.>"),
            "<p><a href=\"HTTP://EXAMPLE.COM/x.\">HTTP://EXAMPLE.COM/x.</a></p>\n"
        );
        assert_eq!(
            body("**<a@b.co>** and `<a@b.co>`"),
            "<p><a href=\"mailto:a@b.co\"><strong>a@b.co</strong></a> and \
             <code>&lt;a@b.co&gt;</code></p>\n"
        );
    }

    #[test]
    fn autolinks_with_other_schemes_stay_text() {
        assert_eq!(
            body("<javascript:alert(1)> <file:///etc/passwd> <data:text/html,x> <irc://x/y>"),
            "<p>&lt;javascript:alert(1)&gt; &lt;file:///etc/passwd&gt; \
             &lt;data:text/html,x&gt; &lt;irc://x/y&gt;</p>\n"
        );
        // Neither is something that only looks like one.
        assert_eq!(
            body("<b>html</b> <not an@email.com> <a@b"),
            "<p>&lt;b&gt;html&lt;/b&gt; &lt;not an@email.com&gt; &lt;a@b</p>\n"
        );
    }

    #[test]
    fn relative_links_to_documents_are_links_only_in_a_document() {
        let md = "[next](chapter-2.md#setup), [up](../index.markdown), [dir](notes/a%20b.MD?x=1) \
                  and [r][r]\n\n[r]: sub/page.md\n";
        assert_eq!(
            page(md),
            "<p><a href=\"chapter-2.html#setup\">next</a>, <a href=\"../index.html\">up</a>, \
             <a href=\"notes/a%20b.html?x=1\">dir</a> and <a href=\"sub/page.html\">r</a></p>\n"
        );
        // In mail they mean nothing to the reader: just the text.
        assert_eq!(body(md), "<p>next, up, dir and r</p>\n");
    }

    #[test]
    fn other_relative_links_stay_text_in_a_document() {
        for url in [
            "notes.txt",
            "page.html",
            "/abs/path.md",
            "//host/x.md",
            "C:/x.md",
            "C:\\x.md",
            "javascript:alert(1).md",
            "x.md.exe",
            ".md",
            "dir/.md",
            "no-extension",
            "a\\b.md",
        ] {
            assert_eq!(page(&format!("[t]({url})")), "<p>t</p>\n", "{url}");
        }
        // Whitespace and control characters, which browsers drop from URLs,
        // could hide a scheme.
        let sneaky = "[t][r]\n\n[r]: <java\tscript:alert(1).md>";
        assert_eq!(page(sneaky), "<p>t</p>\n");
        // A destination cannot go over a line break: no definition, no link.
        assert!(!page("[t][r]\n\n[r]: <java\nscript:x.md>").contains("href"));
    }

    #[test]
    fn hostile_destinations_and_titles_are_escaped() {
        let html = body(
            "[a][r]\n\n[r]: https://x.example/\"<script>alert(1)</script>&x' \"\\\"><img src=x onerror=alert(1)>\"",
        );
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        assert!(
            html.contains("href=\"https://x.example/&quot;&lt;script&gt;"),
            "{html}"
        );
        assert!(html.contains("&amp;x&#39;"), "{html}");
        assert!(
            html.contains("title=\"&quot;&gt;&lt;img src=x onerror=alert(1)&gt;\""),
            "{html}"
        );
        for scheme in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "data:text/html,x",
            "vbscript:x",
            "file:///etc/passwd",
        ] {
            let md = format!("[a][r] [b][] ![i][r]\n\n[r]: {scheme}\n[b]: {scheme}");
            for html in [body(&md), page(&md)] {
                assert!(!html.contains("href"), "{scheme}: {html}");
                // A document shows `data:` and `file:` images, as inline ones.
                if !scheme.starts_with("data:") && !scheme.starts_with("file:") {
                    assert!(!html.contains("src="), "{scheme}: {html}");
                }
            }
        }
        // A hostile label is text.
        assert_eq!(
            body("[<b>&\"][x]\n\n[x]: https://x.example"),
            "<p><a href=\"https://x.example\">&lt;b&gt;&amp;&quot;</a></p>\n"
        );
    }

    #[test]
    fn references_resolve_inside_quotes_and_with_frontmatter() {
        let md = "---\ntitle: T\n---\n> See [a].\n\n[a]: https://x.example\n";
        let html = page(md);
        assert!(
            html.contains(
                "<blockquote>\n<p>See <a href=\"https://x.example\">a</a>.</p>\n</blockquote>"
            ),
            "{html}"
        );
        assert!(!html.contains("[a]:"), "{html}");
        // A definition inside a quote or a list item is not one (as in the editor).
        assert_eq!(
            body("> [q]: https://x.example\n\n[q]"),
            "<blockquote>\n<p>[q]: <a href=\"https://x.example\">https://x.example</a></p>\n</blockquote>\n<p>[q]</p>\n"
        );
    }

    #[test]
    fn document_headings_have_anchor_ids() {
        assert_eq!(
            page("# Setup\n\n## Usage & Tips\n\n### Setup\n\n#### setup ####\n\ntext"),
            "<h1 id=\"setup\">Setup</h1>\n<h2 id=\"usage--tips\">Usage &amp; Tips</h2>\n\
             <h3 id=\"setup-1\">Setup</h3>\n<h4 id=\"setup-2\">setup</h4>\n<p>text</p>\n"
        );
        // Unicode letters stay, punctuation goes.
        assert_eq!(
            page("# Überblick: Größe!\n\n# 日本語 メモ"),
            "<h1 id=\"überblick-größe\">Überblick: Größe!</h1>\n<h1 id=\"日本語-メモ\">日本語 メモ</h1>\n"
        );
        // Inline markup and code count by their text, as Edit's links do.
        assert_eq!(
            page("# The `Foo::bar()` **method** [docs](https://x.example)"),
            "<h1 id=\"the-foobar-method-docshttpsxexample\">The <code>Foo::bar()</code> \
             <strong>method</strong> <a href=\"https://x.example\">docs</a></h1>\n"
        );
        // Frontmatter and quotes are not headings of the page.
        assert_eq!(
            page("---\ntitle: T\n---\n> # Quoted\n\n# After"),
            "<blockquote>\n<h1>Quoted</h1>\n</blockquote>\n<h1 id=\"after\">After</h1>\n"
        );
        // A heading without letters has nothing to link to.
        assert_eq!(page("# !!!"), "<h1>!!!</h1>\n");
    }

    #[test]
    fn heading_ids_are_the_anchors_edit_jumps_to() {
        let md = "# A b\n\n## A b\n\n# C\n\n## A b!\n";
        let doc = crate::analyze_document(md);
        let html = page(md);
        for (n, item) in doc.outline.iter().enumerate() {
            let id = html
                .split("<h")
                .nth(n + 1)
                .and_then(|h| h.split("id=\"").nth(1))
                .and_then(|h| h.split('"').next())
                .expect("an id");
            assert_eq!(
                crate::links::anchor_offset(&doc.outline, id),
                Some(item.byte_offset),
                "{id}"
            );
        }
    }

    #[test]
    fn mail_headings_have_no_ids() {
        let html = email_html("# Setup\n\n[see](#setup)");
        assert!(!html.contains("id="), "{html}");
        assert_eq!(
            body("# Setup\n\n[see](#setup)"),
            "<h1>Setup</h1>\n<p>see</p>\n"
        );
    }

    #[test]
    fn fragments_link_to_headings_only_in_a_document() {
        let md = "# Setup\n\n[see](#setup), [again](#Setup), [two](#setup-1) and [r][r]\n\n\
                  [r]: #Über%20Grund\n";
        // `%20` makes a space, which no heading anchor has.
        assert_eq!(
            page(md),
            "<h1 id=\"setup\">Setup</h1>\n<p><a href=\"#setup\">see</a>, \
             <a href=\"#setup\">again</a>, <a href=\"#setup-1\">two</a> and r</p>\n"
        );
        assert_eq!(body("[a](#setup) [b][r]\n\n[r]: #setup"), "<p>a b</p>\n");
        // Percent-encoded letters are the letters.
        assert_eq!(page("[a](#%C3%9Cber)"), "<p><a href=\"#über\">a</a></p>\n");
        // Cross-document fragments name the same anchors.
        assert_eq!(
            page("[a](other.md#Setup) [b](other.md#a.b) [c](other.md?q=1#Setup)"),
            "<p><a href=\"other.html#setup\">a</a> <a href=\"other.html#a.b\">b</a> \
             <a href=\"other.html?q=1#Setup\">c</a></p>\n"
        );
    }

    #[test]
    fn hostile_fragments_are_not_links() {
        // (Angle brackets of a definition cannot hold `>`.)
        let in_definition = |url: &str| !url.contains(['<', '>']);
        for url in [
            "#",
            "#a%20b",
            "#%00",
            "#%0A",
            "#\"onmouseover=alert(1)",
            "#\"><script>alert(1)</script>",
            "#%22%3E%3Cscript%3E",
            "#a.b",
            "#a&b",
            "#a'b",
            "#a\\b",
            "#javascript:alert(1)",
            "#a/b",
            "#a?b",
        ] {
            let html = page(&format!("[t]({url})"));
            assert_eq!(html, "<p>t</p>\n", "{url}");
            if in_definition(url) {
                let html = page(&format!("[t][r]\n\n[r]: <{url}>"));
                assert_eq!(html, "<p>t</p>\n", "{url}");
            }
        }
        // Whitespace in an angle-bracketed destination, which browsers drop.
        for url in ["#a b", "#a\tb", "#a\u{a0}b"] {
            let html = page(&format!("[t][r]\n\n[r]: <{url}>"));
            assert_eq!(html, "<p>t</p>\n", "{url:?}");
        }
        // Nothing that is let through can break out of the attribute.
        for url in ["#a-b_c", "#%C3%A9", "#ABC"] {
            let html = page(&format!("[t]({url})"));
            assert!(html.starts_with("<p><a href=\"#"), "{html}");
            assert_eq!(html.matches('"').count(), 2, "{html}");
        }
    }

    #[test]
    fn inline_link_titles_are_attributes() {
        assert_eq!(
            body(
                "[a](https://x.example \"Title\") [b](<https://x.example/b> 'Two') [c](https://x.example/c (Three))"
            ),
            "<p><a href=\"https://x.example\" title=\"Title\">a</a> \
             <a href=\"https://x.example/b\" title=\"Two\">b</a> \
             <a href=\"https://x.example/c\" title=\"Three\">c</a></p>\n"
        );
        // No title: as before. A title that does not close is not one.
        assert_eq!(
            body("[a](https://x.example) [b](https://x.example \"open)"),
            "<p><a href=\"https://x.example\">a</a> <a href=\"https://x.example\">b</a></p>\n"
        );
        // Extra blanks are fine.
        assert_eq!(
            body("[a](  https://x.example   \"T\"  )"),
            "<p><a href=\"https://x.example\" title=\"T\">a</a></p>\n"
        );
        // Remote images are links in mail and keep their title; in a document too.
        assert_eq!(
            body("![alt](https://x.example/i.png \"Pic\")"),
            "<p><a href=\"https://x.example/i.png\" title=\"Pic\">alt</a></p>\n"
        );
    }

    #[test]
    fn local_images_keep_their_titles() {
        assert_eq!(
            page("![alt](img/a.png \"A <b> & \\\"q\\\"\")"),
            "<p><img src=\"img/a.png\" alt=\"alt\" title=\"A &lt;b&gt; &amp; &quot;q&quot;\"></p>\n"
        );
        assert_eq!(
            page("![alt](img/a.png)"),
            "<p><img src=\"img/a.png\" alt=\"alt\"></p>\n"
        );
    }

    #[test]
    fn inline_titles_are_escaped() {
        let html = body("[a](https://x.example \"Say \\\"hi\\\" <b> & 'bye'\")");
        assert_eq!(
            html,
            "<p><a href=\"https://x.example\" \
             title=\"Say &quot;hi&quot; &lt;b&gt; &amp; &#39;bye&#39;\">a</a></p>\n"
        );
        let html = body("[a](https://x.example \"\\\"><img src=x onerror=alert(1)>\")");
        assert!(!html.contains("<img"), "{html}");
        assert!(
            html.contains("title=\"&quot;&gt;&lt;img src=x onerror=alert(1)&gt;\""),
            "{html}"
        );
    }
}
