//! The live-rendered Markdown editor that Filament Edit and Filament Mail's
//! composer share. Every Markdown syntax character stays visible and editable;
//! the editor styles the text in place as it is typed.

use crate::{
    FONT_MONO, FONT_SANS, FilamentTheme, InputKeyOutcome, SelectUnit, TextBuffer, TextStep,
    canonical_key, caret_bounds,
};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, CursorStyle, Display, Element, ElementId, Font,
    FontStyle, FontWeight, GlobalElementId, Hsla, InspectorElementId, IntoElement, Keystroke,
    LayoutId, MouseDownEvent, Pixels, Point, Position, ScrollHandle, ShapedLine, SharedString,
    Size, StrikethroughStyle, Style, TextRun, UnderlineStyle, Window, canvas, deferred, div, fill,
    point, prelude::*, px, size,
};
use md_core::{
    AnalyzeOptions, AnalyzedDocument, AnalyzedLine, BlockKind, DocStats, LinePrefix, SpanStyle,
    SpellChecker, TextEdit, analyze_document_with, compute_stats, indent_selection, smart_enter,
    spell::line_has_prose, toggle_checkbox, toggle_heading, toggle_line_prefix,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

/// Custom prose-aware wrapped line layout using GPUI's `ShapedLine` directly.
///
/// Unlike GPUI's built-in `LineWrapper` (which breaks before `"`, `”`, `)`, `]`,
/// `!`, `?`, `*`, `` ` ``, etc. as if they were CJK), this wrapper keeps quotes,
/// punctuation, and Markdown syntax delimiters attached to their words and only
/// wraps at whitespace, after hyphens/dashes, or between CJK characters.
#[derive(Clone, Default)]
pub struct ProseLineLayout {
    pub bounds: Bounds<Pixels>,
    pub line_height: Pixels,
    pub wrap_width: Option<Pixels>,
    pub measured_size: Option<Size<Pixels>>,
    pub segments: Vec<(Range<usize>, ShapedLine)>,
}

impl ProseLineLayout {
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    pub fn position_for_index(&self, local_index: usize) -> Option<Point<Pixels>> {
        if self.segments.is_empty() {
            return None;
        }
        let last_idx = self.segments.len() - 1;
        for (row, (range, shaped)) in self.segments.iter().enumerate() {
            let in_seg = if row == last_idx {
                local_index >= range.start && local_index <= range.end
            } else {
                local_index >= range.start && local_index < range.end
            };
            if in_seg {
                let x = shaped.x_for_index(local_index - range.start);
                return Some(point(
                    self.bounds.origin.x + x,
                    self.bounds.origin.y + self.line_height * (row as f32),
                ));
            }
        }
        let (range, shaped) = self.segments.last()?;
        let x = shaped.x_for_index(range.len());
        Some(point(
            self.bounds.origin.x + x,
            self.bounds.origin.y + self.line_height * (last_idx as f32),
        ))
    }

    /// The wrapped row that `local_index` is drawn on (the same row
    /// [`Self::position_for_index`] puts it on).
    fn row_for_index(&self, local_index: usize) -> Option<usize> {
        let last_idx = self.segments.len().checked_sub(1)?;
        Some(
            self.segments
                .iter()
                .position(|(range, _)| local_index >= range.start && local_index < range.end)
                .unwrap_or(last_idx),
        )
    }

    /// The line-relative index of the character under `pt`, or `None` when
    /// `pt` is not over this line's text (left of it, past the end of a row,
    /// or above or below the line).
    pub fn char_index_at(&self, pt: Point<Pixels>) -> Option<usize> {
        if self.line_height <= px(0.0) {
            return None;
        }
        let rel_y = f32::from(pt.y - self.bounds.origin.y);
        let local_x = pt.x - self.bounds.origin.x;
        if rel_y < 0.0 || local_x < px(0.0) {
            return None;
        }
        let row = (rel_y / f32::from(self.line_height)).floor() as usize;
        let (range, shaped) = self.segments.get(row)?;
        let idx = shaped.index_for_x(local_x)?;
        Some(range.start + idx)
    }

    pub fn index_for_position(&self, pt: Point<Pixels>) -> usize {
        if self.segments.is_empty() || self.line_height <= px(0.0) {
            return 0;
        }
        let rel_y = f32::from(pt.y - self.bounds.origin.y);
        let lh = f32::from(self.line_height);
        let row = (rel_y / lh).floor().max(0.0) as usize;
        let row = row.min(self.segments.len() - 1);
        let (range, shaped) = &self.segments[row];
        let local_x = (pt.x - self.bounds.origin.x).max(px(0.0));
        let idx_in_seg = shaped.closest_index_for_x(local_x);
        range.start + idx_in_seg
    }
}

type SharedProseLayout = Rc<RefCell<ProseLineLayout>>;

struct WrappedLineElement {
    text: SharedString,
    runs: Vec<TextRun>,
    font_size: Pixels,
    line_height: Pixels,
    layout: SharedProseLayout,
}

impl IntoElement for WrappedLineElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for WrappedLineElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text = self.text.clone();
        let runs = self.runs.clone();
        let font_size = self.font_size;
        let line_height = self.line_height;
        let layout_rc = Rc::clone(&self.layout);

        let layout_id = window.request_measured_layout(
            Style::default(),
            move |known, available, window, _cx| {
                let wrap_width = known.width.or(match available.width {
                    AvailableSpace::Definite(w) => Some(w),
                    AvailableSpace::MinContent => Some(px(1.0)),
                    AvailableSpace::MaxContent => None,
                });

                // Never clobber a definite-width wrapped measurement with a
                // subsequent MaxContent (`None`) pass.
                {
                    let state = layout_rc.borrow();
                    if let Some(size) = state.measured_size
                        && (wrap_width.is_none() || wrap_width == state.wrap_width)
                    {
                        return size;
                    }
                }

                let full = window
                    .text_system()
                    .shape_line(text.clone(), font_size, &runs, None);

                let segments: Vec<(Range<usize>, ShapedLine)> = match wrap_width {
                    Some(wrap_w) if wrap_w > px(0.0) && full.width > wrap_w => {
                        let ranges =
                            compute_prose_wrap_ranges(&text, wrap_w, |ix| full.x_for_index(ix));
                        if ranges.len() <= 1 {
                            vec![(0..text.len(), full)]
                        } else {
                            ranges
                                .into_iter()
                                .map(|r| {
                                    let sub_text = SharedString::from(text[r.clone()].to_string());
                                    let sub_runs = slice_text_runs(&runs, r.clone());
                                    let shaped = window
                                        .text_system()
                                        .shape_line(sub_text, font_size, &sub_runs, None);
                                    (r, shaped)
                                })
                                .collect()
                        }
                    }
                    _ => vec![(0..text.len(), full)],
                };

                let rows = segments.len().max(1);
                let measured_w = segments
                    .iter()
                    .map(|(_, s)| s.width)
                    .fold(px(0.0), |a, b| a.max(b))
                    .ceil();
                let measured_h = (line_height * (rows as f32)).ceil();
                let measured = Size {
                    width: measured_w,
                    height: measured_h,
                };

                let mut state = layout_rc.borrow_mut();
                state.line_height = line_height;
                state.wrap_width = wrap_width;
                state.measured_size = Some(measured);
                state.segments = segments;

                measured
            },
        );

        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
        self.layout.borrow_mut().bounds = bounds;
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let state = self.layout.borrow();
        let lh = state.line_height;
        for (row, (_, shaped)) in state.segments.iter().enumerate() {
            let origin = point(bounds.origin.x, bounds.origin.y + lh * (row as f32));
            let _ = shaped.paint_background(origin, lh, window, cx);
            let _ = shaped.paint(origin, lh, window, cx);
        }
    }
}

/// A popup (such as a menu) floated below a position in the document. See
/// [`MarkdownEditor::popup_at`].
struct WordPopup {
    layouts: Rc<RefCell<Vec<LineLayoutEntry>>>,
    byte: usize,
    child: AnyElement,
}

/// The top-left of the text at document offset `byte` and its line height
/// in `layouts`, or `None` when that line is not laid out (or is folded away).
fn layout_position(layouts: &[LineLayoutEntry], byte: usize) -> Option<(Point<Pixels>, Pixels)> {
    let entry = layouts.iter().find(|e| {
        e.byte_start <= byte
            && byte <= e.byte_end
            && e.layout.borrow().bounds().size.height > px(0.0)
    })?;
    let layout = entry.layout.borrow();
    let local = if entry.is_empty {
        0
    } else {
        byte - entry.byte_start
    };
    Some((layout.position_for_index(local)?, layout.line_height()))
}

impl WordPopup {
    /// The top-left of the text at `self.byte` and its line height, from the
    /// line layouts of the current frame.
    fn anchor(&self) -> Option<(Point<Pixels>, Pixels)> {
        layout_position(&self.layouts.borrow(), self.byte)
    }
}

impl IntoElement for WordPopup {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for WordPopup {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let child = self.child.request_layout(window, cx);
        let style = Style {
            position: Position::Absolute,
            display: Display::Flex,
            ..Style::default()
        };
        (window.request_layout(style, [child], cx), child)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let child_bounds = window.layout_bounds(*child);
        let popup = child_bounds.size;
        let viewport = window.viewport_size();
        let margin = px(8.0);
        let gap = px(4.0);
        let mut origin = match self.anchor() {
            Some((pos, line_height)) => {
                let below = pos.y + line_height + gap;
                let above = pos.y - gap - popup.height;
                let y = if below + popup.height > viewport.height - margin && above >= margin {
                    above
                } else {
                    below
                };
                point(pos.x, y)
            }
            None => bounds.origin,
        };
        origin.x = origin
            .x
            .min(viewport.width - margin - popup.width)
            .max(margin);
        origin.y = origin
            .y
            .min(viewport.height - margin - popup.height)
            .max(margin);
        let offset = origin - child_bounds.origin;
        let offset = point(offset.x.round(), offset.y.round());
        window.with_element_offset(offset, |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _child: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// Computes visual line byte ranges for `text` wrapped to `wrap_width` using
/// prose-friendly break rules:
/// - Never splits between a word and adjacent quotes, brackets, sentence
///   punctuation, or Markdown syntax delimiters (`"`, `”`, `)`, `]`, `!`, `?`,
///   `**`, `` ` ``, etc.).
/// - Wraps cleanly at whitespace, after hyphens/dashes (`-`, `—`, `–`) when
///   followed by a word character, and between CJK characters.
/// - Falls back to character-level wrapping only if a single unbreakable token
///   exceeds `wrap_width`.
fn compute_prose_wrap_ranges(
    text: &str,
    wrap_width: Pixels,
    mut x_at: impl FnMut(usize) -> Pixels,
) -> Vec<Range<usize>> {
    if text.is_empty() {
        return vec![0..0];
    }

    let mut ranges = Vec::new();
    let mut line_start = 0usize;
    let mut line_start_x = px(0.0);
    let mut last_break: Option<usize> = None;
    let mut prev_ch: Option<char> = None;

    for (ix, ch) in text.char_indices() {
        let char_end = ix + ch.len_utf8();

        // Check if `ix` is a valid prose wrap boundary (before `ch`).
        if ix > line_start && is_prose_break_before(prev_ch, ch) {
            last_break = Some(ix);
        }

        let right_x = x_at(char_end);
        let seg_width = right_x - line_start_x;

        // Allow trailing spaces to stay on the current line without forcing an early wrap.
        if seg_width > wrap_width && !ch.is_whitespace() && ix > line_start {
            let break_ix = if let Some(b) = last_break
                && b > line_start
            {
                b
            } else {
                // Single unbreakable token wider than wrap_width: break before `ch`.
                ix
            };
            ranges.push(line_start..break_ix);
            line_start = break_ix;
            line_start_x = x_at(line_start);
            last_break = None;

            // Re-check if `ix` is itself a break boundary after advancing `line_start`.
            if ix > line_start && is_prose_break_before(prev_ch, ch) {
                last_break = Some(ix);
            }
        }

        prev_ch = Some(ch);
    }

    if line_start < text.len() || ranges.is_empty() {
        ranges.push(line_start..text.len());
    }
    ranges
}

fn is_prose_break_before(prev: Option<char>, curr: char) -> bool {
    let Some(p) = prev else {
        return false;
    };
    if curr.is_whitespace() {
        return false;
    }
    // Primary break: right after whitespace.
    if p.is_whitespace() {
        return true;
    }
    // Break after hyphen / em-dash / en-dash when followed by a word/alphanumeric char.
    if matches!(p, '-' | '—' | '–') && curr.is_alphanumeric() {
        return true;
    }
    // CJK characters can break between ideographs/kana/hangul.
    if is_cjk(p) || is_cjk(curr) {
        // Don't break right before closing CJK/ASCII punctuation.
        if matches!(
            curr,
            '。' | '、'
                | '，'
                | '．'
                | '！'
                | '？'
                | '」'
                | '』'
                | '）'
                | '】'
                | '.'
                | ','
                | '!'
                | '?'
                | ')'
                | ']'
                | '"'
                | '”'
                | '’'
        ) {
            return false;
        }
        return true;
    }
    false
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
    )
}

fn slice_text_runs(runs: &[TextRun], range: Range<usize>) -> Vec<TextRun> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    for run in runs {
        let run_start = pos;
        let run_end = pos + run.len;
        pos = run_end;
        if run_end <= range.start || run_start >= range.end {
            continue;
        }
        let s = run_start.max(range.start);
        let e = run_end.min(range.end);
        if s < e {
            let mut sliced = run.clone();
            sliced.len = e - s;
            out.push(sliced);
        }
    }
    out
}

/// Stored layout metadata for each rendered logical line so hit-testing,
/// caret positioning, visual Up/Down motion, and scroll reveal work across
/// per-line wrapped elements.
#[derive(Clone)]
pub struct LineLayoutEntry {
    pub byte_start: usize,
    pub byte_end: usize,
    pub is_empty: bool,
    pub layout: SharedProseLayout,
}

/// Misspelled word ranges (line-relative) by line text, for the lines of the
/// last two renders, so unchanged lines are not re-checked on every frame.
/// Only prose lines are cached, and their kind follows from their text, so
/// the text alone is a sound key.
#[derive(Default)]
struct SpellCache {
    /// [`SpellChecker::revision`] the entries were computed with.
    revision: u64,
    current: HashMap<String, Rc<[Range<usize>]>>,
    previous: HashMap<String, Rc<[Range<usize>]>>,
}

/// How often an app should call [`MarkdownEditor::drag_tick`] while
/// [`MarkdownEditor::is_dragging`].
pub const DRAG_TICK: Duration = Duration::from_millis(16);
/// How far the pointer moves, pressed on selected text, before the text is
/// dragged rather than clicked.
const TEXT_DRAG_THRESHOLD: f32 = 6.0;
/// While dragging text, how close to the top or bottom of the editor the
/// pointer scrolls it.
const DRAG_SCROLL_MARGIN: f32 = 32.0;
/// Fastest drag autoscroll, in pixels per tick.
const DRAG_SCROLL_MAX_STEP: f32 = 60.0;

/// A pointer drag that began in the editor.
#[derive(Clone, Debug)]
enum EditorDrag {
    /// Selecting. `origin` is what the press selected (a word after a
    /// double click), which the selection always keeps.
    Select {
        unit: SelectUnit,
        origin: Range<usize>,
    },
    /// Pressed on selected text. Moving away drags the text; releasing first
    /// places the caret at `click`.
    PressOnSelection { at: Point<Pixels>, click: usize },
    /// Dragging the text in `source`. `drop` is where it would land (`None`
    /// over nowhere it can go); `copy` (Ctrl) leaves the source; `outside` is
    /// whether the pointer is off the editor, where releasing drops nothing.
    Text {
        source: Range<usize>,
        drop: Option<usize>,
        copy: bool,
        outside: bool,
    },
}

/// How a drag in the editor ended, so the app can follow up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragEnd {
    /// There was no drag, or it was abandoned.
    None,
    /// A selection drag ended: publish the primary selection.
    Selected,
    /// A press on the selection was released without moving: the caret went
    /// there.
    Clicked,
    /// Dragged text was dropped: the text changed.
    Moved,
}

/// A formatting command, from the toolbar, a shortcut or a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownFormat {
    Bold,
    Italic,
    Strikethrough,
    Code,
    Link,
    Heading(u8),
    BulletList,
    NumberedList,
    TaskList,
    Quote,
}

impl MarkdownFormat {
    /// The format a shortcut applies: Ctrl+B, Ctrl+I, Ctrl+E (code),
    /// Ctrl+Shift+X (strikethrough), Ctrl+L (link), Ctrl+1 to Ctrl+4
    /// (headings), Ctrl+Shift+7 (numbered list), Ctrl+Shift+8 (bulleted list)
    /// and Ctrl+Shift+9 (quote).
    pub fn for_keystroke(ks: &Keystroke) -> Option<Self> {
        let m = &ks.modifiers;
        if !(m.control || m.platform) || m.alt {
            return None;
        }
        let key = canonical_key(&ks.key);
        Some(match (key.as_str(), m.shift) {
            ("b", false) => Self::Bold,
            ("i", false) => Self::Italic,
            ("e", false) => Self::Code,
            ("x", true) => Self::Strikethrough,
            ("l", false) => Self::Link,
            ("1", false) => Self::Heading(1),
            ("2", false) => Self::Heading(2),
            ("3", false) => Self::Heading(3),
            ("4", false) => Self::Heading(4),
            // GPUI reports Shift+8 as `*` without Shift (Shift stays only on
            // letters), but other keyboards may send the digit with Shift.
            ("7", true) | ("&", _) => Self::NumberedList,
            ("8", true) | ("*", _) => Self::BulletList,
            ("9", true) | ("(", _) => Self::Quote,
            _ => return None,
        })
    }

    /// The shortcut, as shown in tooltips and menus.
    pub fn hint(self) -> Option<&'static str> {
        Some(match self {
            Self::Bold => "Ctrl+B",
            Self::Italic => "Ctrl+I",
            Self::Strikethrough => "Ctrl+Shift+X",
            Self::Code => "Ctrl+E",
            Self::Link => "Ctrl+L",
            Self::Heading(1) => "Ctrl+1",
            Self::Heading(2) => "Ctrl+2",
            Self::Heading(3) => "Ctrl+3",
            Self::Heading(4) => "Ctrl+4",
            Self::Heading(_) => return None,
            Self::NumberedList => "Ctrl+Shift+7",
            Self::BulletList => "Ctrl+Shift+8",
            Self::Quote => "Ctrl+Shift+9",
            Self::TaskList => return None,
        })
    }

    /// A short name for tooltips and menus.
    pub fn label(self) -> &'static str {
        match self {
            Self::Bold => "Bold",
            Self::Italic => "Italic",
            Self::Strikethrough => "Strikethrough",
            Self::Code => "Code",
            Self::Link => "Link",
            Self::Heading(1) => "Heading 1",
            Self::Heading(2) => "Heading 2",
            Self::Heading(3) => "Heading 3",
            Self::Heading(_) => "Heading",
            Self::BulletList => "Bulleted list",
            Self::NumberedList => "Numbered list",
            Self::TaskList => "Checklist",
            Self::Quote => "Quote",
        }
    }
}

/// What [`MarkdownEditor::render_lines`] draws besides the text.
pub struct RenderOptions<'a> {
    /// Whether the editor has keyboard focus: draws the caret and accents
    /// the line it is on.
    pub focused: bool,
    /// Find-in-document matches to highlight, in order.
    pub find_matches: &'a [Range<usize>],
    /// The index in `find_matches` of the current match.
    pub active_match: Option<usize>,
    /// Folds a frontmatter block into a one-line summary.
    pub frontmatter_collapsed: bool,
    /// Underlines misspelled words.
    pub spell: Option<&'a SpellChecker>,
    /// Styles the Markdown. When false, every line is drawn as plain body
    /// text, for writing plain-text email.
    pub markdown: bool,
    /// Shown, muted, while the document is empty.
    pub placeholder: &'a str,
    /// Blank space below the last line, so the end of the text can be
    /// scrolled up from the bottom edge.
    pub overscroll: Pixels,
    /// A link to underline as one that a click opens (Ctrl is held over
    /// it): its byte range in the document.
    pub hovered_link: Option<Range<usize>>,
}

impl Default for RenderOptions<'_> {
    fn default() -> Self {
        Self {
            focused: false,
            find_matches: &[],
            active_match: None,
            frontmatter_collapsed: false,
            spell: None,
            markdown: true,
            placeholder: "Start writing Markdown…",
            overscroll: px(120.0),
            hovered_link: None,
        }
    }
}

/// Core state for the live-rendered Markdown editor.
pub struct MarkdownEditor {
    pub buffer: TextBuffer,
    pub doc: AnalyzedDocument,
    pub stats: DocStats,
    pub scroll: ScrollHandle,
    pub line_layouts: Rc<RefCell<Vec<LineLayoutEntry>>>,
    /// Line index requested for an immediate scroll jump (e.g. from Outline).
    pending_scroll_line: Rc<RefCell<Option<usize>>>,
    /// Set by [`MarkdownEditor::reveal_cursor`] until the next frame.
    reveal_requested: Cell<bool>,
    spell_cache: RefCell<SpellCache>,
    /// Caret position right after the last edit. A word ending there is still
    /// being typed, so it is not marked as misspelled yet.
    typing_at: Option<usize>,
    analyze: AnalyzeOptions,
    drag: Option<EditorDrag>,
    /// Whether quoted lines (`> ...`) are spell checked. An email turns this
    /// off: what it quotes is someone else's writing. The line introducing a
    /// quote ("On Monday, Sam wrote:") is skipped with it.
    pub check_quoted_spelling: bool,
}

impl MarkdownEditor {
    pub fn new(initial_text: impl Into<String>) -> Self {
        Self::with_options(initial_text, AnalyzeOptions::default())
    }

    /// An editor whose text is analyzed with `analyze` (for example without
    /// frontmatter, for an email).
    pub fn with_options(initial_text: impl Into<String>, analyze: AnalyzeOptions) -> Self {
        let mut buffer = TextBuffer::from_text(initial_text);
        buffer.place_cursor(0, false);
        buffer.clear_needs_reveal();
        let doc = analyze_document_with(buffer.as_str(), analyze);
        let stats = compute_stats(buffer.as_str());
        Self {
            buffer,
            doc,
            stats,
            scroll: ScrollHandle::new(),
            line_layouts: Rc::new(RefCell::new(Vec::new())),
            pending_scroll_line: Rc::new(RefCell::new(None)),
            reveal_requested: Cell::new(false),
            spell_cache: RefCell::new(SpellCache::default()),
            typing_at: None,
            analyze,
            drag: None,
            check_quoted_spelling: true,
        }
    }

    /// Re-reads the text after it changed. Every change to `buffer` must be
    /// followed by this before the next render.
    pub fn reanalyze(&mut self) {
        self.doc = analyze_document_with(self.buffer.as_str(), self.analyze);
        self.stats = compute_stats(self.buffer.as_str());
        self.typing_at = Some(self.buffer.cursor());
    }

    /// How the text is analyzed (for example whether a leading frontmatter
    /// block is recognized).
    pub fn analyze_options(&self) -> AnalyzeOptions {
        self.analyze
    }

    /// Changes how the text is analyzed, re-reading it when that changes
    /// anything. The text, caret and undo history stay as they are.
    pub fn set_analyze_options(&mut self, analyze: AnalyzeOptions) {
        if self.analyze == analyze {
            return;
        }
        self.analyze = analyze;
        self.doc = analyze_document_with(self.buffer.as_str(), analyze);
    }

    /// Replaces the whole text, emptying the undo history, with the caret at
    /// the start, scrolled to the top.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.buffer = TextBuffer::from_text(text);
        self.buffer.place_cursor(0, false);
        self.buffer.clear_needs_reveal();
        self.drag = None;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.reanalyze();
        self.typing_at = None;
    }

    /// Applies a structural edit as one undo step. Reanalyze afterwards.
    pub fn apply_edit(&mut self, edit: TextEdit) {
        self.buffer
            .replace_range_undoable(edit.range, &edit.replacement, edit.cursor, edit.anchor);
    }

    /// Applies a formatting command at the caret or to the selection.
    /// Reanalyze afterwards.
    pub fn apply_format(&mut self, format: MarkdownFormat) {
        let text = self.buffer.as_str();
        let (cursor, anchor) = (self.buffer.cursor(), self.buffer.anchor());
        let line_prefix = |prefix| toggle_line_prefix(text, cursor, anchor, prefix);
        let edit = match format {
            MarkdownFormat::Bold => return self.buffer.wrap_selection("**", "**", "bold"),
            MarkdownFormat::Italic => return self.buffer.wrap_selection("*", "*", "italic"),
            MarkdownFormat::Strikethrough => {
                return self.buffer.wrap_selection("~~", "~~", "strikethrough");
            }
            MarkdownFormat::Code => return self.buffer.wrap_selection("`", "`", "code"),
            MarkdownFormat::Link => {
                return self.buffer.wrap_selection("[", "](https://)", "link");
            }
            MarkdownFormat::Heading(level) => toggle_heading(text, cursor, level),
            MarkdownFormat::BulletList => line_prefix(LinePrefix::Bullet),
            MarkdownFormat::NumberedList => line_prefix(LinePrefix::Numbered),
            MarkdownFormat::TaskList => line_prefix(LinePrefix::Task),
            MarkdownFormat::Quote => line_prefix(LinePrefix::Quote),
        };
        self.apply_edit(edit);
    }

    /// Checks or unchecks the task on line `line_idx`, leaving the caret
    /// where it is. Returns false when that line is not a task. Reanalyze
    /// afterwards.
    pub fn toggle_task_at_line(&mut self, line_idx: usize) -> bool {
        let Some(line) = self.doc.lines.get(line_idx) else {
            return false;
        };
        let Some(mut edit) = toggle_checkbox(self.buffer.as_str(), line.byte_range.start) else {
            return false;
        };
        edit.cursor = self.buffer.cursor();
        edit.anchor = self.buffer.anchor();
        self.apply_edit(edit);
        true
    }

    /// Checks or unchecks the task the caret is on. Returns false when it is
    /// not on a task. Reanalyze afterwards.
    pub fn toggle_task_at_cursor(&mut self) -> bool {
        match toggle_checkbox(self.buffer.as_str(), self.buffer.cursor()) {
            Some(edit) => {
                self.apply_edit(edit);
                true
            }
            None => false,
        }
    }

    /// Whether Tab would indent here rather than do nothing useful: on a list
    /// or task line, or with a selection over several lines. Apps where Tab
    /// also moves between fields ask this first.
    pub fn tab_indents(&self) -> bool {
        let text = self.buffer.as_str();
        if self
            .buffer
            .selection()
            .is_some_and(|sel| text[sel].contains('\n'))
        {
            return true;
        }
        let line = self.line_index_for_byte(self.buffer.cursor());
        self.doc.lines.get(line).is_some_and(|l| {
            matches!(
                l.kind,
                BlockKind::ListItem { .. } | BlockKind::TaskListItem { .. }
            )
        })
    }

    /// Handles a key for the editor: Up/Down and Page Up/Down by what is on
    /// screen, Home/End to the wrapped row's edge first, Tab and Shift+Tab
    /// indenting lines, Enter continuing lists and quotes, then everything
    /// [`TextBuffer::handle_keystroke`] does. Reanalyze after any outcome but
    /// `Ignored`.
    pub fn handle_key(&mut self, ks: &Keystroke, cx: &mut App) -> InputKeyOutcome {
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        let key = canonical_key(&ks.key);
        match key.as_str() {
            "up" | "down" if !ctrl => {
                self.move_vertical_visual(if key == "up" { -1 } else { 1 }, shift);
                return InputKeyOutcome::Consumed;
            }
            "pageup" | "pagedown" if !ctrl => {
                self.move_page(if key == "pageup" { -1 } else { 1 }, shift);
                return InputKeyOutcome::Consumed;
            }
            // Pressed again, Home and End go on to the edge of the whole line
            // (below).
            "home" | "end" if !ctrl => {
                if let Some(edge) = self.visual_row_edge(key == "home") {
                    self.buffer.set_preferred_x(None);
                    self.buffer.move_to(edge, shift);
                    return InputKeyOutcome::Consumed;
                }
            }
            "tab" if !ctrl => {
                let edit = indent_selection(
                    self.buffer.as_str(),
                    self.buffer.cursor(),
                    self.buffer.anchor(),
                    shift,
                );
                self.apply_edit(edit);
                return InputKeyOutcome::Consumed;
            }
            "enter" if !ctrl && !shift && self.buffer.selection().is_none() => {
                if let Some(edit) = smart_enter(self.buffer.as_str(), self.buffer.cursor()) {
                    self.apply_edit(edit);
                    return InputKeyOutcome::Consumed;
                }
            }
            _ => {}
        }
        self.buffer.handle_keystroke(ks, true, false, cx)
    }

    /// Line-relative ranges of the misspelled words on `line`.
    fn misspelled_in_line(
        &self,
        line: &AnalyzedLine,
        checker: &SpellChecker,
    ) -> Rc<[Range<usize>]> {
        let text = &self.buffer.as_str()[line.byte_range.clone()];
        if text.is_empty() || !line_has_prose(&line.kind) || self.is_unchecked_quote(line, text) {
            return Rc::from([]);
        }
        let mut cache = self.spell_cache.borrow_mut();
        if cache.revision != checker.revision() {
            cache.current.clear();
            cache.previous.clear();
            cache.revision = checker.revision();
        }
        if let Some(hit) = cache.current.get(text) {
            return Rc::clone(hit);
        }
        if let Some((key, hit)) = cache.previous.remove_entry(text) {
            cache.current.insert(key, Rc::clone(&hit));
            return hit;
        }
        let found: Rc<[Range<usize>]> = checker.misspelled_words(line, text).into();
        cache.current.insert(text.to_string(), Rc::clone(&found));
        found
    }

    /// Whether `line` is quoted text, or the line ending in `:` that
    /// introduces a quote, while [`Self::check_quoted_spelling`] is off.
    fn is_unchecked_quote(&self, line: &AnalyzedLine, text: &str) -> bool {
        if self.check_quoted_spelling {
            return false;
        }
        let quote = |kind: &BlockKind| matches!(kind, BlockKind::Blockquote { .. });
        quote(&line.kind)
            || (text.trim_end().ends_with(':')
                && self
                    .doc
                    .lines
                    .get(line.line_index + 1)
                    .is_some_and(|next| quote(&next.kind)))
    }

    /// The misspelled word (as a document byte range) that contains or ends
    /// at `byte`.
    pub fn misspelling_at(&self, byte: usize, checker: &SpellChecker) -> Option<Range<usize>> {
        let line = self.doc.lines.get(self.line_index_for_byte(byte))?;
        let start = line.byte_range.start;
        self.misspelled_in_line(line, checker)
            .iter()
            .map(|r| (start + r.start)..(start + r.end))
            .find(|r| r.start <= byte && byte <= r.end)
    }

    /// The first misspelled word starting at or after `from`, or (going
    /// backward) the last one ending at or before `from`, wrapping around
    /// the document.
    pub fn next_misspelling(
        &self,
        from: usize,
        forward: bool,
        checker: &SpellChecker,
    ) -> Option<Range<usize>> {
        let lines = &self.doc.lines;
        if lines.is_empty() {
            return None;
        }
        let first = self.line_index_for_byte(from);
        let count = lines.len();
        // One extra step revisits the starting line for the part before
        // (or after) `from`.
        for step in 0..=count {
            let idx = if forward {
                (first + step) % count
            } else {
                (first + count * 2 - step) % count
            };
            let line = &lines[idx];
            let start = line.byte_range.start;
            let words = self.misspelled_in_line(line, checker);
            let mut ranges = words.iter().map(|r| (start + r.start)..(start + r.end));
            let wrapped = step == count;
            let found = if forward {
                ranges.find(|r| wrapped || step > 0 || r.start >= from)
            } else {
                ranges.rev().find(|r| wrapped || step > 0 || r.end <= from)
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// Floats `popup` just below the text at document offset `byte` (above
    /// it when there is no room below), clamped to the window. The position
    /// comes from the current frame's line layout, so it is right even on the
    /// frame that scrolls the text into view.
    pub fn popup_at(&self, byte: usize, popup: AnyElement) -> AnyElement {
        deferred(WordPopup {
            layouts: Rc::clone(&self.line_layouts),
            byte,
            child: popup,
        })
        .with_priority(1)
        .into_any_element()
    }

    pub fn jump_to_line(&mut self, line_index: usize) {
        if let Some(line) = self.doc.lines.get(line_index) {
            self.buffer.move_to(line.byte_range.start, false);
            *self.pending_scroll_line.borrow_mut() = Some(line_index);
        }
    }

    /// Scrolls the caret into view on the next frame, even while another
    /// field has keyboard focus, centering it if it is out of view. The
    /// editor otherwise follows its caret only while focused, and only far
    /// enough to show it; this is for moves made from outside it, such as a
    /// find bar selecting the match being typed.
    pub fn reveal_cursor(&self) {
        self.reveal_requested.set(true);
    }

    /// Maps a window point to a UTF-8 byte offset in `self.buffer`.
    pub fn byte_index_for_point(&self, pt: Point<Pixels>) -> usize {
        let layouts = self.line_layouts.borrow();
        if layouts.is_empty() {
            return self.buffer.as_str().len();
        }
        // Find the line whose vertical bounds contain `pt.y`, or nearest line.
        let mut chosen_idx = None;
        for (i, entry) in layouts.iter().enumerate() {
            let b = entry.layout.borrow().bounds();
            if b.size.height <= px(0.0) {
                continue;
            }
            if pt.y < b.top() {
                chosen_idx = Some(i);
                break;
            }
            if pt.y <= b.bottom() {
                chosen_idx = Some(i);
                break;
            }
            chosen_idx = Some(i);
        }
        let Some(idx) = chosen_idx else {
            return self.buffer.as_str().len();
        };
        let entry = &layouts[idx];
        if entry.is_empty {
            return entry.byte_start;
        }
        let local = entry.layout.borrow().index_for_position(pt);
        let line_len = entry.byte_end - entry.byte_start;
        let clamped = local.min(line_len);
        let mut target = entry.byte_start + clamped;
        let text = self.buffer.as_str();
        while target > entry.byte_start && !text.is_char_boundary(target) {
            target -= 1;
        }
        target
    }

    /// The document offset of the character under `pt`, or `None` when the
    /// point is not over text. Unlike [`Self::byte_index_for_point`], which
    /// finds the nearest caret position, this tells whether a press landed on
    /// a character (such as one in the selection).
    pub fn char_at_point(&self, pt: Point<Pixels>) -> Option<usize> {
        let layouts = self.line_layouts.borrow();
        layouts.iter().filter(|e| !e.is_empty).find_map(|entry| {
            let local = entry.layout.borrow().char_index_at(pt)?;
            Some(entry.byte_start + local)
        })
    }

    /// Whether `pt` is over a selected character.
    pub fn is_on_selection(&self, pt: Point<Pixels>) -> bool {
        self.buffer
            .selection()
            .is_some_and(|sel| self.char_at_point(pt).is_some_and(|c| sel.contains(&c)))
    }

    /// Scrolls by `delta` (positive shows more of what is below), within the
    /// scroll range. Returns whether the view moved.
    pub fn scroll_by(&self, delta: Pixels) -> bool {
        let mut offset = self.scroll.offset();
        let max = self.scroll.max_offset().height.max(px(0.0));
        let y = (offset.y - delta).min(px(0.0)).max(-max);
        if (y - offset.y).abs() < px(0.5) {
            return false;
        }
        offset.y = y;
        self.scroll.set_offset(offset);
        true
    }

    /// The caret's top-left and line height in the last frame's layout.
    fn caret_position(&self) -> Option<(Point<Pixels>, Pixels)> {
        self.position_for_byte(self.buffer.cursor())
    }

    /// Page Up / Page Down: moves the caret about a screenful (`dir` < 0 is
    /// up) and scrolls the view as far, so the caret keeps its place on
    /// screen. On the first or last screen it goes to the start or end of the
    /// document. Returns false before the first layout.
    pub fn move_page(&mut self, dir: isize, extend: bool) -> bool {
        let viewport = self.scroll.bounds();
        let Some((caret, line_h)) = self.caret_position() else {
            return false;
        };
        if viewport.size.height <= px(0.0) || dir == 0 {
            return false;
        }
        let page = (viewport.size.height - line_h * 2.0).max(line_h);
        let x = self.buffer.preferred_x().unwrap_or(caret.x);
        let step = if dir < 0 { -page } else { page };
        let cursor = self.buffer.cursor();
        let mut target = self.byte_index_for_point(point(x, caret.y + line_h * 0.5 + step));
        if target == cursor {
            target = if dir < 0 {
                0
            } else {
                self.buffer.as_str().len()
            };
        }
        self.scroll_by(step);
        self.buffer.set_preferred_x(Some(x));
        self.buffer.move_to(target, extend);
        true
    }

    /// Where Home or End goes first: the start or end of the wrapped row the
    /// caret is on. `None` when that is where the caret already is (so the
    /// key goes on to the edge of the whole line), or before layout.
    pub fn visual_row_edge(&self, at_start: bool) -> Option<usize> {
        let cursor = self.buffer.cursor();
        let layouts = self.line_layouts.borrow();
        let entry = layouts.get(self.line_index_for_byte(cursor))?;
        if entry.is_empty {
            return None;
        }
        let l = entry.layout.borrow();
        let row = l.row_for_index(cursor.saturating_sub(entry.byte_start))?;
        let range = l.segments[row].0.clone();
        let local = if at_start {
            range.start
        } else if row + 1 == l.segments.len() {
            range.end
        } else {
            // The end of a wrapped row is drawn at the start of the next, so
            // stop before its last character (usually the space it broke at).
            let row_text = &self.buffer.as_str()[entry.byte_start..entry.byte_start + range.end];
            row_text
                .char_indices()
                .next_back()
                .map_or(range.end, |(i, _)| i)
                .max(range.start)
        };
        let target = entry.byte_start + local;
        (target != cursor).then_some(target)
    }

    /// Moves the caret vertically by one visual line (handling wrapped lines
    /// and crossing logical line boundaries while preserving `preferred_x`).
    pub fn move_vertical_visual(&mut self, dir: isize, extend: bool) {
        if dir == 0 {
            return;
        }
        let layouts = self.line_layouts.borrow();
        if layouts.is_empty() {
            drop(layouts);
            self.buffer.move_vertical(dir, extend);
            return;
        }

        let cursor = self.buffer.cursor();
        let line_idx = self.line_index_for_byte(cursor);
        let Some(entry) = layouts.get(line_idx) else {
            drop(layouts);
            self.buffer.move_vertical(dir, extend);
            return;
        };

        let local_cursor = if entry.is_empty {
            0
        } else {
            cursor.saturating_sub(entry.byte_start)
        };
        let (caret_pos, line_h, bounds) = {
            let l = entry.layout.borrow();
            let Some(pos) = l.position_for_index(local_cursor) else {
                drop(l);
                drop(layouts);
                self.buffer.move_vertical(dir, extend);
                return;
            };
            (pos, l.line_height(), l.bounds())
        };

        let x = self.buffer.preferred_x().unwrap_or(caret_pos.x);

        // Try stepping inside the same wrapped logical line first.
        let candidate_y = caret_pos.y + line_h * (dir as f32) + line_h * 0.5;
        let stays_in_line = if dir < 0 {
            candidate_y >= bounds.top()
        } else {
            candidate_y <= bounds.bottom()
        };

        if stays_in_line && !entry.is_empty {
            let local = entry
                .layout
                .borrow()
                .index_for_position(point(x, candidate_y));
            let target = (entry.byte_start + local).min(entry.byte_end);
            if target != cursor {
                drop(layouts);
                self.buffer.set_preferred_x(Some(x));
                self.buffer.move_to(target, extend);
                return;
            }
        }

        // Cross into the previous or next visible logical line.
        let mut next_line_idx = line_idx as isize + dir;
        while next_line_idx >= 0
            && (next_line_idx as usize) < layouts.len()
            && layouts[next_line_idx as usize]
                .layout
                .borrow()
                .bounds()
                .size
                .height
                <= px(0.0)
        {
            next_line_idx += dir;
        }

        if next_line_idx < 0 {
            drop(layouts);
            self.buffer.set_preferred_x(Some(x));
            self.buffer.move_to(0, extend);
            return;
        }
        if (next_line_idx as usize) >= layouts.len() {
            let end = self.buffer.as_str().len();
            drop(layouts);
            self.buffer.set_preferred_x(Some(x));
            self.buffer.move_to(end, extend);
            return;
        }

        let target_entry = &layouts[next_line_idx as usize];
        let target = if target_entry.is_empty {
            target_entry.byte_start
        } else {
            let tl = target_entry.layout.borrow();
            let tb = tl.bounds();
            let th = tl.line_height();
            let ty = if dir < 0 {
                tb.bottom() - th * 0.5
            } else {
                tb.top() + th * 0.5
            };
            let local = tl.index_for_position(point(x, ty));
            (target_entry.byte_start + local).min(target_entry.byte_end)
        };
        drop(layouts);
        self.buffer.set_preferred_x(Some(x));
        self.buffer.move_to(target, extend);
    }

    pub fn line_index_for_byte(&self, byte_offset: usize) -> usize {
        match self.doc.lines.binary_search_by(|line| {
            if byte_offset < line.byte_range.start {
                std::cmp::Ordering::Greater
            } else if byte_offset > line.byte_range.end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        }) {
            Ok(i) => i,
            Err(i) => i.min(self.doc.lines.len().saturating_sub(1)),
        }
    }

    /// The top-left of the text at document offset `byte` and its line
    /// height, from the last frame's layout.
    fn position_for_byte(&self, byte: usize) -> Option<(Point<Pixels>, Pixels)> {
        layout_position(&self.line_layouts.borrow(), byte)
    }

    /// The UTF-16 offset nearest `pt`, for input methods.
    pub fn utf16_index_for_point(&self, pt: Point<Pixels>) -> usize {
        self.buffer.byte_to_utf16(self.byte_index_for_point(pt))
    }

    /// Where the text in UTF-16 `range` is on screen, for placing an input
    /// method's candidate window.
    pub fn bounds_for_utf16(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        let start = self.buffer.utf16_to_byte(range.start);
        let end = self.buffer.utf16_to_byte(range.end);
        let (origin, line_height) = self.position_for_byte(start)?;
        let width = self
            .position_for_byte(end)
            .filter(|(p, _)| p.y == origin.y && p.x > origin.x)
            .map_or(px(1.0), |(p, _)| p.x - origin.x);
        Some(Bounds {
            origin,
            size: size(width, line_height),
        })
    }

    // ---- pointer drags ---------------------------------------------------------------

    /// A left press: places the caret, or selects the word (double click) or
    /// line (triple click) there, and a drag from it selects. A press on
    /// selected text instead starts dragging that text. While
    /// [`Self::is_dragging`], the app feeds the pointer to
    /// [`Self::drag_to`] and [`Self::drag_tick`] and ends with
    /// [`Self::end_drag`].
    pub fn press(&mut self, event: &MouseDownEvent) {
        let unit = SelectUnit::for_click_count(event.click_count);
        let shift = event.modifiers.shift;
        let idx = self.byte_index_for_point(event.position);
        self.drag = Some(
            if unit == SelectUnit::Char && !shift && self.is_on_selection(event.position) {
                EditorDrag::PressOnSelection {
                    at: event.position,
                    click: idx,
                }
            } else {
                let origin = self
                    .buffer
                    .click_select(idx, unit, shift && unit == SelectUnit::Char);
                EditorDrag::Select { unit, origin }
            },
        );
    }

    /// A middle click pastes `text` (the primary selection) where it was
    /// clicked. Reanalyze afterwards.
    pub fn paste_at(&mut self, pos: Point<Pixels>, text: &str) {
        let idx = self.byte_index_for_point(pos);
        self.buffer.place_cursor(idx, false);
        self.buffer.paste_text(text, true);
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Whether a press on selected text is being dragged (or might be).
    /// Escape cancels those with [`Self::cancel_text_drag`].
    pub fn is_dragging_text(&self) -> bool {
        matches!(
            self.drag,
            Some(EditorDrag::Text { .. } | EditorDrag::PressOnSelection { .. })
        )
    }

    /// Follows the pointer at `pos` through a drag; `copy` is whether Ctrl
    /// is held. Returns whether anything visible changed.
    pub fn drag_to(&mut self, pos: Point<Pixels>, copy: bool) -> bool {
        let Some(drag) = self.drag.clone() else {
            return false;
        };
        match drag {
            EditorDrag::Select { unit, origin } => {
                let viewport = self.scroll.bounds();
                // Past the top or bottom, select to the edge that is
                // scrolling into view, not to text still out of sight.
                let y = if viewport.size.height > px(1.0) {
                    pos.y.max(viewport.top()).min(viewport.bottom() - px(1.0))
                } else {
                    pos.y
                };
                let idx = self.byte_index_for_point(point(pos.x, y));
                self.buffer.drag_select(&origin, idx, unit)
            }
            EditorDrag::PressOnSelection { at, .. } => {
                let moved = pos - at;
                let far = moved.x.abs().max(moved.y.abs()) >= px(TEXT_DRAG_THRESHOLD);
                match self.buffer.selection() {
                    Some(source) if far => {
                        self.drag = Some(EditorDrag::Text {
                            source,
                            drop: None,
                            copy: false,
                            outside: false,
                        });
                        self.drag_to(pos, copy);
                        true
                    }
                    _ => false,
                }
            }
            EditorDrag::Text {
                source,
                drop,
                copy: was_copy,
                outside,
            } => {
                let outside_now = !self.scroll.bounds().contains(&pos);
                let new_drop = (!outside_now)
                    .then(|| self.byte_index_for_point(pos))
                    .filter(|&dest| self.buffer.can_move_text(&source, dest, copy));
                if new_drop == drop && copy == was_copy && outside_now == outside {
                    return false;
                }
                self.drag = Some(EditorDrag::Text {
                    source,
                    drop: new_drop,
                    copy,
                    outside: outside_now,
                });
                true
            }
        }
    }

    /// One tick of a drag, every [`DRAG_TICK`] while it lasts: scrolls while
    /// the pointer is past the top or bottom of the editor (or, dragging
    /// text, close to them), faster the further it is, and keeps the
    /// selection or drop spot under the pointer as the text scrolls (by
    /// wheel, too) or Ctrl changes. Returns whether anything visible changed.
    pub fn drag_tick(&mut self, pos: Point<Pixels>, copy: bool) -> bool {
        let margin = match &self.drag {
            Some(EditorDrag::Select { .. }) => px(0.0),
            Some(EditorDrag::Text { .. }) => px(DRAG_SCROLL_MARGIN),
            Some(EditorDrag::PressOnSelection { .. }) => return self.drag_to(pos, copy),
            None => return false,
        };
        let mut changed = self.drag_to(pos, copy);
        let viewport = self.scroll.bounds();
        let beside = pos.x >= viewport.left() && pos.x <= viewport.right();
        let dragging_text = matches!(self.drag, Some(EditorDrag::Text { .. }));
        if viewport.size.height <= margin * 2.0 || (!beside && dragging_text) {
            return changed;
        }
        let top = viewport.top() + margin;
        let bottom = viewport.bottom() - margin;
        let past = if pos.y < top {
            pos.y - top
        } else if pos.y > bottom {
            pos.y - bottom
        } else {
            return changed;
        };
        let step = (past.abs() * 0.5)
            .max(px(2.0))
            .min(px(DRAG_SCROLL_MAX_STEP));
        changed |= self.scroll_by(if past < px(0.0) { -step } else { step });
        changed
    }

    /// Ends the drag. `release` holds whether Ctrl was down when the button
    /// came up, and is `None` when the drag was abandoned, which drops no
    /// text. Reanalyze when this returns [`DragEnd::Moved`].
    pub fn end_drag(&mut self, release: Option<bool>) -> DragEnd {
        match self.drag.take() {
            None => DragEnd::None,
            Some(EditorDrag::Select { .. }) => DragEnd::Selected,
            Some(EditorDrag::PressOnSelection { click, .. }) => {
                self.buffer.place_cursor(click, false);
                DragEnd::Clicked
            }
            Some(EditorDrag::Text { source, drop, .. }) => {
                // A reload or a switch of document during the drag leaves a
                // different selection, and nothing to move.
                if let (Some(copy), Some(dest)) = (release, drop)
                    && self.buffer.selection() == Some(source.clone())
                    && self.buffer.move_text(source, dest, copy)
                {
                    DragEnd::Moved
                } else {
                    DragEnd::None
                }
            }
        }
    }

    /// Escape while dragging text puts it back: nothing moves, and the rest
    /// of the press does nothing. Returns false when no text was dragged.
    pub fn cancel_text_drag(&mut self) -> bool {
        if !self.is_dragging_text() {
            return false;
        }
        self.drag = None;
        true
    }

    /// The pointer shape a drag shows everywhere in the window.
    pub fn drag_cursor(&self) -> Option<CursorStyle> {
        match &self.drag {
            Some(EditorDrag::Select { .. }) => Some(CursorStyle::IBeam),
            Some(EditorDrag::Text { outside: true, .. }) => Some(CursorStyle::OperationNotAllowed),
            Some(EditorDrag::Text { copy: true, .. }) => Some(CursorStyle::DragCopy),
            Some(EditorDrag::Text { .. }) => Some(CursorStyle::Arrow),
            Some(EditorDrag::PressOnSelection { .. }) | None => None,
        }
    }

    /// Where dragged text would land.
    fn drop_caret(&self) -> Option<usize> {
        match &self.drag {
            Some(EditorDrag::Text { drop, .. }) => *drop,
            _ => None,
        }
    }

    /// Renders all analyzed lines with live typography while keeping every
    /// Markdown syntax character visible and editable. With
    /// `frontmatter_collapsed` and a frontmatter block, the frontmatter lines
    /// fold into a compact interactive summary bar. With a `spell` checker,
    /// misspelled words get a wavy underline. While text is dragged, a caret
    /// marks where it would land.
    pub fn render_lines(
        &self,
        theme: &FilamentTheme,
        options: RenderOptions<'_>,
        on_toggle_task: impl Fn(usize, &mut gpui::Window, &mut gpui::App) + 'static + Clone,
        on_toggle_frontmatter: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static + Clone,
    ) -> AnyElement {
        let RenderOptions {
            focused,
            find_matches,
            active_match,
            frontmatter_collapsed,
            spell,
            markdown,
            placeholder,
            overscroll,
            hovered_link,
        } = options;
        let text = self.buffer.as_str();
        let cursor = self.buffer.cursor();
        let active_line_idx = self.line_index_for_byte(cursor);
        let selection = self.buffer.selection();
        let marked = self.buffer.marked_range();
        if spell.is_some() {
            // Entries for lines not rendered since the last frame age out.
            let mut cache = self.spell_cache.borrow_mut();
            cache.previous = std::mem::take(&mut cache.current);
        }
        let typing_at = self
            .typing_at
            .filter(|&at| at == cursor && selection.is_none());

        let fm_block = self.doc.frontmatter.as_ref();
        let fm_range = fm_block.map(|fm| fm.line_range.clone());
        // If the user explicitly moved the caret inside frontmatter while collapsed, unfold it visually.
        let collapse_fm = frontmatter_collapsed
            && markdown
            && fm_range
                .as_ref()
                .is_some_and(|r| !r.contains(&active_line_idx));

        let mut new_layouts = Vec::with_capacity(self.doc.lines.len());
        let mut line_elements: Vec<AnyElement> = Vec::with_capacity(self.doc.lines.len());

        for line in &self.doc.lines {
            if collapse_fm
                && let Some(ref fm) = fm_block
                && fm.line_range.contains(&line.line_index)
            {
                new_layouts.push(LineLayoutEntry {
                    byte_start: line.byte_range.start,
                    byte_end: line.byte_range.end,
                    is_empty: true,
                    layout: Rc::new(RefCell::new(ProseLineLayout::default())),
                });
                if line.line_index == fm.line_range.start {
                    let toggle = on_toggle_frontmatter.clone();
                    let fmt_label = fm.format.label();
                    let delim = fm.format.delimiter();
                    let field_count = fm.fields.len();
                    let summary = format!(
                        "{delim}  FRONTMATTER · {fmt_label} · {field_count} {}",
                        if field_count == 1 { "field" } else { "fields" }
                    );
                    line_elements.push(
                        div()
                            .id("fm-collapsed-bar")
                            .w_full()
                            .mb(px(10.0))
                            .px(px(12.0))
                            .py(px(7.0))
                            .bg(theme.surf2)
                            .border_1()
                            .border_color(theme.line)
                            .border_l_2()
                            .border_color(theme.line2)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                toggle(window, cx);
                            })
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(theme.text(TextStep::Value))
                                    .text_color(theme.mute)
                                    .child(summary),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(theme.text(TextStep::Value))
                                    .text_color(theme.sig)
                                    .child("Expand"),
                            )
                            .into_any_element(),
                    );
                }
                continue;
            }

            let is_active = focused && line.line_index == active_line_idx;
            let raw_slice = &text[line.byte_range.clone()];
            let is_empty = raw_slice.is_empty();
            let show_placeholder = text.is_empty() && line.line_index == 0;
            // Plain text: the same line, without its Markdown.
            let plain_line;
            let styled_line = if markdown {
                line
            } else {
                plain_line = AnalyzedLine {
                    line_index: line.line_index,
                    byte_range: line.byte_range.clone(),
                    kind: BlockKind::Paragraph,
                    spans: Vec::new(),
                };
                &plain_line
            };
            let display_str = if show_placeholder {
                SharedString::from(placeholder.to_string())
            } else if is_empty {
                SharedString::from(" ")
            } else {
                SharedString::from(raw_slice.to_string())
            };

            let (font_size, line_height, default_font, default_color) =
                line_typography(&styled_line.kind, theme);

            let misspelled: Vec<Range<usize>> = match spell {
                Some(checker) if !is_empty => {
                    let line_start = line.byte_range.start;
                    self.misspelled_in_line(line, checker)
                        .iter()
                        .filter(|r| typing_at != Some(line_start + r.end))
                        .filter(|r| {
                            marked.as_ref().is_none_or(|m| {
                                m.end <= line_start + r.start || line_start + r.end <= m.start
                            })
                        })
                        .cloned()
                        .collect()
                }
                _ => Vec::new(),
            };

            let runs = if is_empty {
                vec![TextRun {
                    len: display_str.len(),
                    font: default_font,
                    color: if show_placeholder {
                        theme.mute.opacity(0.6)
                    } else {
                        default_color
                    },
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }]
            } else {
                build_line_runs(
                    styled_line,
                    raw_slice,
                    default_font,
                    default_color,
                    theme,
                    is_active,
                    selection.as_ref(),
                    marked.as_ref(),
                    find_matches,
                    active_match,
                    &misspelled,
                    hovered_link.as_ref(),
                )
            };

            let layout = Rc::new(RefCell::new(ProseLineLayout::default()));
            let wrapped = WrappedLineElement {
                text: display_str,
                runs,
                font_size: px(font_size),
                line_height: px(line_height),
                layout: Rc::clone(&layout),
            };

            new_layouts.push(LineLayoutEntry {
                byte_start: line.byte_range.start,
                byte_end: line.byte_range.end,
                is_empty,
                layout: Rc::clone(&layout),
            });

            let local_cursor = if is_active {
                Some(if is_empty {
                    0
                } else {
                    cursor.saturating_sub(line.byte_range.start)
                })
            } else {
                None
            };

            line_elements.push(render_line_row(
                styled_line,
                wrapped,
                layout,
                line_height,
                theme,
                is_active,
                local_cursor,
                on_toggle_task.clone(),
                on_toggle_frontmatter.clone(),
            ));
        }

        *self.line_layouts.borrow_mut() = new_layouts;

        // Invisible post-layout canvas to handle caret scroll reveal & outline jump.
        let layouts_rc = Rc::clone(&self.line_layouts);
        let scroll = self.scroll.clone();
        let center_if_hidden = self.reveal_requested.take();
        let needs_reveal = center_if_hidden || (focused && self.buffer.needs_reveal());
        let pending_jump = Rc::clone(&self.pending_scroll_line);
        let active_cursor_line = active_line_idx;
        let active_cursor_byte = cursor;
        if needs_reveal {
            self.buffer.clear_needs_reveal();
        }

        div()
            .w_full()
            .relative()
            .flex()
            .flex_col()
            .children(line_elements)
            .child(div().w_full().h(overscroll).flex_shrink_0())
            .child(
                canvas(
                    move |_bounds, window, _cx| {
                        let layouts = layouts_rc.borrow();
                        if let Some(jump_idx) = pending_jump.borrow_mut().take()
                            && let Some(entry) = layouts.get(jump_idx)
                        {
                            let b = entry.layout.borrow().bounds();
                            let vp = scroll.bounds();
                            if vp.size.height > px(0.0) && b.size.height > px(0.0) {
                                let mut off = scroll.offset();
                                off.y += vp.top() + px(28.0) - b.top();
                                if off.y > px(0.0) {
                                    off.y = px(0.0);
                                }
                                scroll.set_offset(off);
                                window.request_animation_frame();
                                return;
                            }
                        }

                        if needs_reveal && let Some(entry) = layouts.get(active_cursor_line) {
                            let local = if entry.is_empty {
                                0
                            } else {
                                active_cursor_byte.saturating_sub(entry.byte_start)
                            };
                            let l = entry.layout.borrow();
                            if let Some(pos) = l.position_for_index(local) {
                                let vp = scroll.bounds();
                                if vp.size.height > px(0.0) {
                                    let lh = l.line_height();
                                    let mut off = scroll.offset();
                                    let before = off.y;
                                    let pad = px(20.0);
                                    if center_if_hidden
                                        && (pos.y < vp.top() || pos.y + lh > vp.bottom())
                                    {
                                        off.y += vp.center().y - (pos.y + lh / 2.0);
                                    } else if pos.y < vp.top() + pad {
                                        off.y += (vp.top() + pad) - pos.y;
                                    } else if pos.y + lh > vp.bottom() - pad {
                                        off.y -= (pos.y + lh) - (vp.bottom() - pad);
                                    }
                                    if off.y > px(0.0) {
                                        off.y = px(0.0);
                                    }
                                    if (off.y - before).abs() > px(0.5) {
                                        scroll.set_offset(off);
                                        window.request_animation_frame();
                                    }
                                }
                            }
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .w(px(0.0))
                .h(px(0.0)),
            )
            .when_some(self.drop_caret(), |d, byte| {
                d.child(self.drop_caret_marker(byte, theme.sig))
            })
            .into_any_element()
    }

    /// A caret two device pixels wide at `byte`, placed from the current
    /// frame's line layout.
    fn drop_caret_marker(&self, byte: usize, color: Hsla) -> impl IntoElement {
        let layouts = Rc::clone(&self.line_layouts);
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let Some((pos, line_height)) = layout_position(&layouts.borrow(), byte) else {
                    return;
                };
                let mut bounds = caret_bounds(pos, line_height, window.scale_factor());
                bounds.size.width *= 2.0;
                window.paint_quad(fill(bounds, color));
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_0()
    }
}

fn make_font(family: &'static str, weight: FontWeight, style: FontStyle) -> Font {
    Font {
        family: family.into(),
        features: Default::default(),
        fallbacks: None,
        weight,
        style,
    }
}

fn line_typography(kind: &BlockKind, theme: &FilamentTheme) -> (f32, f32, Font, Hsla) {
    match kind {
        BlockKind::Heading { level, .. } => {
            let (sz, lh, weight) = match level {
                1 => (28.0, 38.0, FontWeight::BOLD),
                2 => (22.0, 31.0, FontWeight::SEMIBOLD),
                3 => (18.5, 27.0, FontWeight::SEMIBOLD),
                4 => (16.5, 25.0, FontWeight::MEDIUM),
                5 => (15.5, 24.0, FontWeight::MEDIUM),
                _ => (15.0, 23.0, FontWeight::MEDIUM),
            };
            (
                theme.sf(sz),
                theme.sf(lh),
                make_font(FONT_SANS, weight, FontStyle::Normal),
                theme.ink,
            )
        }
        BlockKind::CodeFence { .. }
        | BlockKind::CodeLine { .. }
        | BlockKind::FrontmatterFence { .. }
        | BlockKind::FrontmatterLine => (
            theme.sf(13.5),
            theme.sf(21.5),
            make_font(FONT_MONO, FontWeight::NORMAL, FontStyle::Normal),
            theme.ink,
        ),
        BlockKind::TableRow { .. } => (
            theme.sf(14.0),
            theme.sf(22.5),
            make_font(FONT_MONO, FontWeight::NORMAL, FontStyle::Normal),
            theme.ink,
        ),
        BlockKind::Blockquote { .. } => (
            theme.sf(15.0),
            theme.sf(25.0),
            make_font(FONT_SANS, FontWeight::NORMAL, FontStyle::Italic),
            theme.ink,
        ),
        _ => (
            theme.sf(15.0),
            theme.sf(25.0),
            make_font(FONT_SANS, FontWeight::NORMAL, FontStyle::Normal),
            theme.ink,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_line_runs(
    line: &AnalyzedLine,
    raw: &str,
    default_font: Font,
    default_color: Hsla,
    theme: &FilamentTheme,
    is_active: bool,
    selection: Option<&Range<usize>>,
    marked: Option<&Range<usize>>,
    find_matches: &[Range<usize>],
    active_match: Option<usize>,
    misspelled: &[Range<usize>],
    hovered_link: Option<&Range<usize>>,
) -> Vec<TextRun> {
    let len = raw.len();
    let line_start = line.byte_range.start;
    let line_end = line.byte_range.end;

    let mut cuts: Vec<usize> = Vec::with_capacity(line.spans.len() * 2 + 8);
    cuts.push(0);
    cuts.push(len);

    for sp in &line.spans {
        if sp.range.start <= len && sp.range.end <= len {
            cuts.push(sp.range.start);
            cuts.push(sp.range.end);
        }
    }

    let local_sel = selection.and_then(|s| intersect_local(s, line_start, line_end));
    if let Some(ref r) = local_sel {
        cuts.push(r.start);
        cuts.push(r.end);
    }

    let local_marked = marked.and_then(|m| intersect_local(m, line_start, line_end));
    if let Some(ref r) = local_marked {
        cuts.push(r.start);
        cuts.push(r.end);
    }

    let mut local_matches: Vec<(Range<usize>, bool)> = Vec::new();
    for (idx, m) in find_matches.iter().enumerate() {
        if m.start >= line_end {
            break;
        }
        if let Some(r) = intersect_local(m, line_start, line_end) {
            cuts.push(r.start);
            cuts.push(r.end);
            local_matches.push((r, active_match == Some(idx)));
        }
    }

    for r in misspelled {
        cuts.push(r.start.min(len));
        cuts.push(r.end.min(len));
    }

    let local_link = hovered_link.and_then(|l| intersect_local(l, line_start, line_end));
    if let Some(ref r) = local_link {
        cuts.push(r.start);
        cuts.push(r.end);
    }

    cuts.sort_unstable();
    cuts.dedup();

    let mut runs = Vec::with_capacity(cuts.len());
    for pair in cuts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if a >= b {
            continue;
        }

        let span_style = line
            .spans
            .iter()
            .find(|s| s.range.start <= a && b <= s.range.end)
            .map(|s| s.style)
            .unwrap_or_default();

        let mut font = default_font.clone();
        let mut color = default_color;
        let mut bg: Option<Hsla> = None;
        let mut underline: Option<UnderlineStyle> = None;
        let mut strikethrough: Option<StrikethroughStyle> = None;

        apply_span_style(
            span_style,
            &line.kind,
            theme,
            is_active,
            &mut font,
            &mut color,
            &mut bg,
            &mut underline,
            &mut strikethrough,
        );

        if misspelled.iter().any(|r| r.start <= a && b <= r.end) {
            underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.danger),
                wavy: true,
            });
        }

        if let Some(ref lr) = local_link
            && lr.start <= a
            && b <= lr.end
        {
            underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.sig),
                wavy: false,
            });
        }

        for (mr, is_current) in &local_matches {
            if mr.start <= a && b <= mr.end {
                bg = Some(if *is_current {
                    theme.sig.opacity(0.38)
                } else {
                    theme.warn.opacity(0.28)
                });
            }
        }

        if let Some(ref mr) = local_marked
            && mr.start <= a
            && b <= mr.end
        {
            underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.ink),
                wavy: false,
            });
        }

        if let Some(ref sr) = local_sel
            && sr.start <= a
            && b <= sr.end
        {
            bg = Some(theme.selection_bg);
        }

        runs.push(TextRun {
            len: b - a,
            font,
            color,
            background_color: bg,
            underline,
            strikethrough,
        });
    }

    runs
}

#[allow(clippy::too_many_arguments)]
fn apply_span_style(
    s: SpanStyle,
    kind: &BlockKind,
    theme: &FilamentTheme,
    is_active: bool,
    font: &mut Font,
    color: &mut Hsla,
    bg: &mut Option<Hsla>,
    underline: &mut Option<UnderlineStyle>,
    strikethrough: &mut Option<StrikethroughStyle>,
) {
    if s.code {
        font.family = FONT_MONO.into();
        if !matches!(
            kind,
            BlockKind::CodeFence { .. }
                | BlockKind::CodeLine { .. }
                | BlockKind::FrontmatterFence { .. }
                | BlockKind::FrontmatterLine
                | BlockKind::TableRow { .. }
        ) {
            *bg = Some(theme.surf2);
        }
    }
    if s.bold {
        font.weight = FontWeight::BOLD;
    }
    if s.italic {
        font.style = FontStyle::Italic;
    }
    if s.strike {
        *strikethrough = Some(StrikethroughStyle {
            thickness: px(1.0),
            color: Some(theme.mute),
        });
    }
    if s.dim {
        *color = theme.mute;
    }
    if s.link_label {
        *color = theme.sig;
        *underline = Some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(theme.sig.opacity(0.7)),
            wavy: false,
        });
    }
    if s.accent_marker {
        *color = theme.sig;
    } else if s.syntax {
        *color = if is_active {
            if matches!(
                kind,
                BlockKind::Heading { .. } | BlockKind::CodeFence { .. }
            ) {
                theme.sig
            } else {
                theme.line2
            }
        } else {
            theme.mute.opacity(0.68)
        };
    }
    if s.link_url {
        font.family = FONT_MONO.into();
        *color = if is_active {
            theme.mute
        } else {
            theme.mute.opacity(0.65)
        };
    }
}

fn intersect_local(
    global: &Range<usize>,
    line_start: usize,
    line_end: usize,
) -> Option<Range<usize>> {
    let s = global.start.max(line_start);
    let e = global.end.min(line_end);
    if s < e {
        Some((s - line_start)..(e - line_start))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn render_line_row(
    line: &AnalyzedLine,
    wrapped: WrappedLineElement,
    layout: SharedProseLayout,
    line_height: f32,
    theme: &FilamentTheme,
    is_active: bool,
    local_cursor: Option<usize>,
    on_toggle_task: impl Fn(usize, &mut gpui::Window, &mut gpui::App) + 'static,
    on_toggle_frontmatter: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let caret_color = theme.sig;
    let layout_for_caret = layout;
    let mut text_box = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .relative()
        .min_h(px(line_height))
        .child(wrapped);

    if let Some(lc) = local_cursor {
        text_box = text_box.child(
            canvas(
                |_, _, _| {},
                move |_bounds, _, window, _| {
                    let l = layout_for_caret.borrow();
                    let origin = l
                        .position_for_index(lc)
                        .unwrap_or_else(|| l.bounds().origin);
                    let h = l.line_height();
                    window.paint_quad(fill(
                        caret_bounds(origin, h, window.scale_factor()),
                        caret_color,
                    ));
                },
            )
            .absolute()
            .inset_0(),
        );
    }

    let mut row = div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .relative()
        .flex()
        .flex_row()
        .items_start();

    match &line.kind {
        BlockKind::FrontmatterFence { is_opening } => {
            let border_color = if is_active { theme.sig } else { theme.line2 };
            row = row
                .bg(theme.surf2)
                .border_l_2()
                .border_color(border_color)
                .px(px(12.0))
                .when(*is_opening, |d| d.pt(px(6.0)))
                .when(!*is_opening, |d| d.pb(px(6.0)).mb(px(10.0)));
            if *is_opening {
                let collapse_btn = div()
                    .id("fm-collapse-inline")
                    .flex_shrink_0()
                    .ml(px(8.0))
                    .px(px(6.0))
                    .py(px(1.0))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.surf)
                    .font_family(FONT_MONO)
                    .text_size(theme.text(TextStep::Value))
                    .text_color(theme.mute)
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.sig).text_color(theme.ink))
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_toggle_frontmatter(window, cx);
                    })
                    .child("Collapse");
                return row.child(text_box).child(collapse_btn).into_any_element();
            }
        }
        BlockKind::FrontmatterLine => {
            let border_color = if is_active { theme.sig } else { theme.line2 };
            row = row
                .bg(theme.surf2)
                .border_l_2()
                .border_color(border_color)
                .px(px(12.0));
        }
        BlockKind::Heading { level, .. } => {
            let pt = match level {
                1 => theme.sf(16.0),
                2 => theme.sf(14.0),
                3 => theme.sf(10.0),
                _ => theme.sf(6.0),
            };
            let pb = if *level <= 2 {
                theme.sf(6.0)
            } else {
                theme.sf(2.0)
            };
            row = row.pt(px(pt)).pb(px(pb));
            if *level == 1 {
                row = row
                    .border_b_1()
                    .border_color(theme.line)
                    .mb(px(theme.sf(6.0)));
            }
        }
        BlockKind::CodeFence { is_opening, .. } => {
            let border_color = if is_active { theme.sig } else { theme.line2 };
            row = row
                .bg(theme.surf2)
                .border_l_2()
                .border_color(border_color)
                .px(px(12.0))
                .when(*is_opening, |d| d.pt(px(6.0)).mt(px(4.0)))
                .when(!*is_opening, |d| d.pb(px(6.0)).mb(px(4.0)));
        }
        BlockKind::CodeLine { .. } => {
            let border_color = if is_active { theme.sig } else { theme.line2 };
            row = row
                .bg(theme.surf2)
                .border_l_2()
                .border_color(border_color)
                .px(px(12.0));
        }
        BlockKind::Blockquote { .. } => {
            let bar = if is_active { theme.sig } else { theme.line2 };
            row = row
                .border_l_2()
                .border_color(bar)
                .pl(px(12.0))
                .py(px(1.0))
                .bg(if is_active {
                    theme.hover
                } else {
                    theme.surf2.opacity(0.35)
                });
        }
        BlockKind::ThematicBreak => {
            let rule_color = theme.line;
            row = row.py(px(6.0)).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let y = bounds.origin.y + bounds.size.height * 0.5;
                        window.paint_quad(fill(
                            Bounds {
                                origin: point(bounds.origin.x + px(48.0), y),
                                size: size((bounds.size.width - px(48.0)).max(px(0.0)), px(1.0)),
                            },
                            rule_color,
                        ));
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        BlockKind::TaskListItem { checked, .. } => {
            let line_idx = line.line_index;
            let checked = *checked;
            let box_color = if checked { theme.sig } else { theme.line2 };
            let check_btn = div()
                .id(("task-toggle", line_idx))
                .flex_shrink_0()
                .w(px(14.0))
                .h(px(14.0))
                .mt(px((line_height - 14.0) * 0.5))
                .mr(px(8.0))
                .border_1()
                .border_color(box_color)
                .when(checked, |d| d.bg(theme.sig))
                .cursor_pointer()
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_toggle_task(line_idx, window, cx);
                });
            row = row.py(px(1.0)).child(check_btn);
        }
        BlockKind::TableRow { is_separator } => {
            row = row
                .px(px(8.0))
                .when(*is_separator, |d| d.bg(theme.surf2.opacity(0.45)))
                .when(!*is_separator, |d| {
                    d.border_b_1().border_color(theme.line.opacity(0.45))
                });
        }
        _ => {
            row = row.py(px(1.0));
        }
    }

    if is_active
        && !matches!(
            line.kind,
            BlockKind::CodeFence { .. }
                | BlockKind::CodeLine { .. }
                | BlockKind::FrontmatterFence { .. }
                | BlockKind::FrontmatterLine
                | BlockKind::Blockquote { .. }
        )
    {
        row = row.bg(theme.hover);
    }

    row.child(text_box).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_shortcuts_match_shifted_symbols() {
        let parse = |spec: &str| MarkdownFormat::for_keystroke(&Keystroke::parse(spec).unwrap());
        // What GPUI sends on Linux for Ctrl+Shift+8: the symbol, no Shift.
        assert_eq!(parse("ctrl-*"), Some(MarkdownFormat::BulletList));
        assert_eq!(parse("ctrl-shift-8"), Some(MarkdownFormat::BulletList));
        assert_eq!(parse("ctrl-&"), Some(MarkdownFormat::NumberedList));
        assert_eq!(parse("ctrl-("), Some(MarkdownFormat::Quote));
        assert_eq!(parse("ctrl-8"), None);
        assert_eq!(parse("ctrl-shift-x"), Some(MarkdownFormat::Strikethrough));
        assert_eq!(parse("ctrl-b"), Some(MarkdownFormat::Bold));
        assert_eq!(parse("ctrl-shift-b"), None);
    }

    #[test]
    fn quoted_spelling_can_be_skipped() {
        let checker = SpellChecker::new(
            "test",
            "SET UTF-8\nTRY esianrtolcdugmphbyfvkwz\n",
            "3\nhello\nworld\nthe\n",
        )
        .unwrap();
        let text =
            "hello wrold\n\nOn Monday, Sam wrote:\n> teh world\n> hello\n\nhello:\nthe wrold";
        let mut editor = MarkdownEditor::with_options(text, AnalyzeOptions { frontmatter: false });
        let misspelled = |editor: &MarkdownEditor| -> Vec<&str> {
            let mut words = Vec::new();
            let mut from = 0;
            while let Some(range) = editor.next_misspelling(from, true, &checker) {
                if range.start < from || words.len() > 10 {
                    break;
                }
                from = range.end;
                words.push(&text[range]);
            }
            words
        };
        assert_eq!(
            misspelled(&editor),
            ["wrold", "On", "Monday", "Sam", "wrote", "teh", "wrold"]
        );
        editor.check_quoted_spelling = false;
        // The quote and the line introducing it are skipped; a colon before
        // ordinary text is not.
        assert_eq!(misspelled(&editor), ["wrold", "wrold"]);
    }

    fn wrap_monospace(text: &str, max_cols: usize) -> Vec<String> {
        let ranges = compute_prose_wrap_ranges(text, px(max_cols as f32 * 10.0), |ix| {
            let chars = text[..ix].chars().count();
            px(chars as f32 * 10.0)
        });
        ranges.into_iter().map(|r| text[r].to_string()).collect()
    }

    #[test]
    fn keeps_quotes_and_markdown_punctuation_glued_to_words() {
        // `"world"` is 7 chars; at width 12, it must wrap as a whole token, never splitting before `"`!
        let lines = wrap_monospace("hello \"world\" here", 12);
        assert_eq!(lines, vec!["hello ", "\"world\" here"]);

        // Curly quotes & closing punctuation stay glued to the word.
        let lines2 = wrap_monospace("alpha “beta!” gamma", 12);
        assert_eq!(lines2, vec!["alpha ", "“beta!” ", "gamma"]);

        // Bold Markdown delimiter stays glued to the word.
        let lines3 = wrap_monospace("some **bold** text", 12);
        assert_eq!(lines3, vec!["some ", "**bold** ", "text"]);
    }

    fn checker() -> SpellChecker {
        SpellChecker::new("test", "SET UTF-8\n", "4\nthe\ncat\nsat\ncode\n").unwrap()
    }

    #[test]
    fn finds_misspellings_at_and_after_positions() {
        let text = "the cta sat\n```\nkode\n```\nsat teh mat";
        let editor = MarkdownEditor::new(text);
        let spell = checker();
        let cta = 4..7;
        let teh = text.find("teh").unwrap();
        let teh = teh..teh + 3;
        let mat = text.find("mat").unwrap();
        let mat = mat..mat + 3;

        assert_eq!(editor.misspelling_at(5, &spell), Some(cta.clone()));
        assert_eq!(editor.misspelling_at(7, &spell), Some(cta.clone()));
        assert_eq!(editor.misspelling_at(1, &spell), None);
        // Code is never checked.
        assert_eq!(
            editor.misspelling_at(text.find("kode").unwrap(), &spell),
            None
        );

        assert_eq!(editor.next_misspelling(0, true, &spell), Some(cta.clone()));
        assert_eq!(
            editor.next_misspelling(cta.end, true, &spell),
            Some(teh.clone())
        );
        assert_eq!(
            editor.next_misspelling(teh.end, true, &spell),
            Some(mat.clone())
        );
        assert_eq!(
            editor.next_misspelling(mat.end, true, &spell),
            Some(cta.clone())
        );

        assert_eq!(
            editor.next_misspelling(mat.start, false, &spell),
            Some(teh.clone())
        );
        assert_eq!(
            editor.next_misspelling(teh.start, false, &spell),
            Some(cta.clone())
        );
        assert_eq!(editor.next_misspelling(cta.start, false, &spell), Some(mat));
    }

    #[test]
    fn accepted_words_are_no_longer_misspelled() {
        let editor = MarkdownEditor::new("the cta sat");
        let mut spell = checker();
        assert_eq!(editor.misspelling_at(5, &spell), Some(4..7));
        spell.accept("cta");
        assert_eq!(editor.misspelling_at(5, &spell), None);
        assert_eq!(editor.next_misspelling(0, true, &spell), None);
    }

    #[test]
    fn wraps_at_hyphens_and_long_tokens() {
        let lines = wrap_monospace("a self-contained test", 10);
        assert_eq!(lines, vec!["a self-", "contained ", "test"]);

        let long = wrap_monospace("abcdefghijkl", 5);
        assert_eq!(long, vec!["abcde", "fghij", "kl"]);
    }
}
