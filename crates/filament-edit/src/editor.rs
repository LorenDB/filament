use filament_ui::{FONT_MONO, FONT_SANS, FilamentTheme, TextBuffer, caret_bounds};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Display, Element, ElementId, Font, FontStyle,
    FontWeight, GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId, Pixels, Point,
    Position, ScrollHandle, ShapedLine, SharedString, Size, StrikethroughStyle, Style, TextRun,
    UnderlineStyle, Window, canvas, deferred, div, fill, point, prelude::*, px, size,
};
use md_core::{
    AnalyzedDocument, AnalyzedLine, BlockKind, DocStats, SpanStyle, SpellChecker, analyze_document,
    compute_stats, spell::line_has_prose,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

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

impl WordPopup {
    /// The top-left of the text at `self.byte` and its line height, from the
    /// line layouts of the current frame.
    fn anchor(&self) -> Option<(Point<Pixels>, Pixels)> {
        let layouts = self.layouts.borrow();
        let entry = layouts
            .iter()
            .find(|e| e.byte_start <= self.byte && self.byte <= e.byte_end)?;
        let layout = entry.layout.borrow();
        if layout.bounds().size.height <= px(0.0) {
            return None;
        }
        let local = if entry.is_empty {
            0
        } else {
            self.byte - entry.byte_start
        };
        Some((layout.position_for_index(local)?, layout.line_height()))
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

/// Core state for the live-rendered Markdown editor.
pub struct MarkdownEditor {
    pub buffer: TextBuffer,
    pub doc: AnalyzedDocument,
    pub stats: DocStats,
    pub scroll: ScrollHandle,
    pub line_layouts: Rc<RefCell<Vec<LineLayoutEntry>>>,
    /// Line index requested for an immediate scroll jump (e.g. from Outline).
    pending_scroll_line: Rc<RefCell<Option<usize>>>,
    spell_cache: RefCell<SpellCache>,
    /// Caret position right after the last edit. A word ending there is still
    /// being typed, so it is not marked as misspelled yet.
    typing_at: Option<usize>,
}

impl MarkdownEditor {
    pub fn new(initial_text: impl Into<String>) -> Self {
        let mut buffer = TextBuffer::from_text(initial_text);
        buffer.place_cursor(0, false);
        buffer.clear_needs_reveal();
        let doc = analyze_document(buffer.as_str());
        let stats = compute_stats(buffer.as_str());
        Self {
            buffer,
            doc,
            stats,
            scroll: ScrollHandle::new(),
            line_layouts: Rc::new(RefCell::new(Vec::new())),
            pending_scroll_line: Rc::new(RefCell::new(None)),
            spell_cache: RefCell::new(SpellCache::default()),
            typing_at: None,
        }
    }

    pub fn reanalyze(&mut self) {
        self.doc = analyze_document(self.buffer.as_str());
        self.stats = compute_stats(self.buffer.as_str());
        self.typing_at = Some(self.buffer.cursor());
    }

    /// Line-relative ranges of the misspelled words on `line`.
    fn misspelled_in_line(
        &self,
        line: &AnalyzedLine,
        checker: &SpellChecker,
    ) -> Rc<[Range<usize>]> {
        let text = &self.buffer.as_str()[line.byte_range.clone()];
        if text.is_empty() || !line_has_prose(&line.kind) {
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
        let cursor = self.buffer.cursor();
        let layouts = self.line_layouts.borrow();
        let entry = layouts.get(self.line_index_for_byte(cursor))?;
        let l = entry.layout.borrow();
        if l.bounds().size.height <= px(0.0) {
            return None;
        }
        let local = if entry.is_empty {
            0
        } else {
            cursor.saturating_sub(entry.byte_start)
        };
        Some((l.position_for_index(local)?, l.line_height()))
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

    /// Renders all analyzed lines with live typography while keeping every
    /// Markdown syntax character visible and editable. When `frontmatter_collapsed`
    /// is true and the document has a frontmatter block, the frontmatter lines fold
    /// into a compact interactive summary bar. With a `spell` checker,
    /// misspelled words get a wavy underline. `drop_caret` marks where
    /// dragged text would land.
    #[allow(clippy::too_many_arguments)]
    pub fn render_lines(
        &self,
        theme: &FilamentTheme,
        focused: bool,
        find_matches: &[Range<usize>],
        active_match: Option<usize>,
        frontmatter_collapsed: bool,
        spell: Option<&SpellChecker>,
        drop_caret: Option<usize>,
        on_toggle_task: impl Fn(usize, &mut gpui::Window, &mut gpui::App) + 'static + Clone,
        on_toggle_frontmatter: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static + Clone,
    ) -> AnyElement {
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
                                    .text_size(theme.sz(12.0))
                                    .text_color(theme.mute)
                                    .child(summary),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(theme.sz(11.0))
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
            let display_str = if show_placeholder {
                SharedString::from("Start writing Markdown…")
            } else if is_empty {
                SharedString::from(" ")
            } else {
                SharedString::from(raw_slice.to_string())
            };

            let (font_size, line_height, default_font, default_color) =
                line_typography(&line.kind, theme);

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
                    line,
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
                line,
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
        let needs_reveal = focused && self.buffer.needs_reveal();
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
            .child(div().w_full().h(px(120.0)).flex_shrink_0())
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
                                    if pos.y < vp.top() + pad {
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
            .when_some(drop_caret, |d, byte| {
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
                let layouts = layouts.borrow();
                let Some(entry) = layouts.iter().find(|e| {
                    e.byte_start <= byte
                        && byte <= e.byte_end
                        && e.layout.borrow().bounds().size.height > px(0.0)
                }) else {
                    return;
                };
                let l = entry.layout.borrow();
                let local = if entry.is_empty {
                    0
                } else {
                    byte - entry.byte_start
                };
                let Some(pos) = l.position_for_index(local) else {
                    return;
                };
                let mut bounds = caret_bounds(pos, l.line_height(), window.scale_factor());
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
                    .text_size(theme.sz(10.5))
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
