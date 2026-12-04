use crate::tokens::FilamentTheme;
use gpui::{
    App, Bounds, ClipboardItem, Div, FontWeight, HighlightStyle, Keystroke, Pixels, Point,
    ScrollHandle, Stateful, StyledText, TextLayout, canvas, div, fill, point, prelude::*, px, size,
};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKeyOutcome {
    Consumed,
    Submit,
    Ignored,
}

/// Bounds for a one-device-pixel bar caret.
///
/// The caret is a hard-edged quad. A fractional width drawn at a fractional x
/// covers one or two physical pixels depending on where its edges fall
/// relative to pixel centers, so it looks thicker and thinner as it moves.
/// The origin is snapped to the device-pixel grid and the width is exactly
/// one device pixel, so the caret stays 1px wide at every position and scale.
pub fn caret_bounds(origin: Point<Pixels>, height: Pixels, scale_factor: f32) -> Bounds<Pixels> {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let snap = |logical: f32| (logical * scale).round() / scale;
    let width = 1.0 / scale;
    let height = (f32::from(height) * scale).round().max(1.0) / scale;
    Bounds {
        origin: point(px(snap(f32::from(origin.x))), px(snap(f32::from(origin.y)))),
        size: size(px(width), px(height)),
    }
}

/// Normalize a platform key name so `Left`, `arrowleft`, and `left` match.
pub fn canonical_key(key: &str) -> String {
    let mut lower = key.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("kp_") {
        lower = rest.to_string();
    }
    match lower.as_str() {
        "arrowleft" | "arrow_left" | "arrow-left" | "left_arrow" | "leftarrow" | "←" => {
            "left".into()
        }
        "arrowright" | "arrow_right" | "arrow-right" | "right_arrow" | "rightarrow" | "→" => {
            "right".into()
        }
        "arrowup" | "arrow_up" | "arrow-up" | "up_arrow" | "uparrow" | "↑" => "up".into(),
        "arrowdown" | "arrow_down" | "arrow-down" | "down_arrow" | "downarrow" | "↓" => {
            "down".into()
        }
        _ => lower,
    }
}

/// What an edit was, so a run of typing (or of backspaces) undoes as one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    Deleting,
    Other,
}

/// The text and caret as they were before an edit.
#[derive(Debug, Clone)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: usize,
}

/// What a click selects, and what a drag that follows it grows by: a double
/// click takes words and a triple click lines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SelectUnit {
    #[default]
    Char,
    Word,
    Line,
}

impl SelectUnit {
    pub fn for_click_count(count: usize) -> Self {
        match count {
            2 => Self::Word,
            3 => Self::Line,
            _ => Self::Char,
        }
    }
}

/// Undo history is kept to this many steps and bytes.
const HISTORY_STEPS: usize = 200;
const HISTORY_BYTES: usize = 4 * 1024 * 1024;

pub struct TextBuffer {
    text: String,
    /// Steps Undo walks back through, and those Redo walks forward through.
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The last edit and where the caret ended, to merge a run of the same kind.
    last_edit: Option<(EditKind, usize)>,
    /// Text an input method is composing (not yet committed), as a byte range.
    marked: Option<Range<usize>>,
    cursor: usize,
    anchor: usize,
    /// Window x kept stable while moving vertically through wrapped lines.
    preferred_x: Option<Pixels>,
    /// Shared with the `StyledText` painted last frame. Hit-testing reads it
    /// between frames; it is replaced on every render so the layout cache
    /// cannot reuse a measurement for different text.
    layout: RefCell<TextLayout>,
    layout_ready: Rc<Cell<bool>>,
    display_masked: Cell<bool>,
    /// Byte offset where the painted text starts (`render_from`); 0 for the whole text.
    display_start: Cell<usize>,
    /// Set when the caret moved by keyboard or an edit. A click does not set
    /// it: the pointer is already on the visible text, and scrolling to the
    /// caret on that frame is what makes the field jump after a wheel scroll.
    needs_reveal: Rc<Cell<bool>>,
    /// Horizontal caret reveal for single-line fields. Multiline callers pass
    /// their own scroll handle.
    h_scroll: ScrollHandle,
}

impl Default for TextBuffer {
    fn default() -> Self {
        Self {
            text: String::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            marked: None,
            cursor: 0,
            anchor: 0,
            preferred_x: None,
            layout: RefCell::new(TextLayout::default()),
            layout_ready: Rc::new(Cell::new(false)),
            display_masked: Cell::new(false),
            display_start: Cell::new(0),
            needs_reveal: Rc::new(Cell::new(false)),
            h_scroll: ScrollHandle::new(),
        }
    }
}

impl std::fmt::Debug for TextBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextBuffer")
            .field("text", &self.text)
            .field("cursor", &self.cursor)
            .field("anchor", &self.anchor)
            .finish()
    }
}

impl TextBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_text(s: impl Into<String>) -> Self {
        let mut buf = Self::default();
        buf.set_text(s);
        buf
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn anchor(&self) -> usize {
        self.anchor
    }

    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn preferred_x(&self) -> Option<Pixels> {
        self.preferred_x
    }

    pub fn set_preferred_x(&mut self, x: Option<Pixels>) {
        self.preferred_x = x;
    }

    pub fn needs_reveal(&self) -> bool {
        self.needs_reveal.get()
    }

    pub fn clear_needs_reveal(&self) {
        self.needs_reveal.set(false);
    }

    pub fn request_reveal(&self) {
        self.needs_reveal.set(true);
    }

    /// Applies an arbitrary byte-range replacement as a single undoable edit.
    pub fn replace_range_undoable(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        new_cursor: usize,
        new_anchor: usize,
    ) {
        let start = self.clamp_boundary(range.start);
        let end = self.clamp_boundary(range.end);
        self.begin_edit(EditKind::Other);
        self.text.replace_range(start..end, replacement);
        self.cursor = self.clamp_boundary(new_cursor);
        self.anchor = self.clamp_boundary(new_anchor);
        self.preferred_x = None;
        self.mark_dirty();
        self.end_edit(EditKind::Other);
    }

    /// Moves cursor (and optionally keeps anchor) and marks that the caret should be revealed.
    pub fn move_to(&mut self, index: usize, extend: bool) {
        let index = self.clamp_boundary(index);
        self.cursor = index;
        if !extend {
            self.anchor = index;
        }
        self.needs_reveal.set(true);
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.anchor = 0;
        self.forget_history();
        self.mark_dirty();
    }

    /// Replaces the text (and forgets earlier edits: it is a new document).
    pub fn set_text(&mut self, s: impl Into<String>) {
        self.text = s.into();
        let len = self.text.len();
        self.cursor = len;
        self.anchor = len;
        self.forget_history();
        self.mark_dirty();
    }

    /// Replaces the text as an edit the person can undo.
    pub fn replace_text(&mut self, s: impl Into<String>) {
        self.begin_edit(EditKind::Other);
        self.text = s.into();
        let len = self.text.len();
        self.cursor = len;
        self.anchor = len;
        self.end_edit(EditKind::Other);
        self.mark_dirty();
    }

    fn forget_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.last_edit = None;
        self.marked = None;
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    /// Called before text changes: remembers how things were, unless this continues a
    /// run of the same kind of edit at the caret.
    fn begin_edit(&mut self, kind: EditKind) {
        let continues = kind != EditKind::Other
            && self.last_edit == Some((kind, self.cursor))
            && self.selection().is_none();
        if continues {
            return;
        }
        self.undo.push(self.snapshot());
        self.redo.clear();
        let mut bytes: usize = self.undo.iter().map(|s| s.text.len()).sum();
        while self.undo.len() > HISTORY_STEPS || (bytes > HISTORY_BYTES && self.undo.len() > 1) {
            bytes -= self.undo.remove(0).text.len();
        }
    }

    fn end_edit(&mut self, kind: EditKind) {
        self.last_edit = Some((kind, self.cursor));
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Steps back one edit. Returns whether anything changed.
    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.snapshot());
        self.restore(previous);
        true
    }

    /// Steps forward again after an undo.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.snapshot());
        self.restore(next);
        true
    }

    fn restore(&mut self, s: Snapshot) {
        self.text = s.text;
        self.cursor = self.clamp_boundary(s.cursor);
        self.anchor = self.clamp_boundary(s.anchor);
        self.last_edit = None;
        self.marked = None;
        self.mark_dirty();
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        if self.cursor == self.anchor {
            None
        } else {
            Some(self.cursor.min(self.anchor)..self.cursor.max(self.anchor))
        }
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection().map(|r| &self.text[r])
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
        self.needs_reveal.set(true);
    }

    /// Whether Cut/Copy have anything to act on. Masked (password) buffers never expose
    /// their text.
    pub fn can_copy(&self, masked: bool) -> bool {
        !masked && self.selection().is_some()
    }

    /// Copies the selection to the clipboard; returns whether anything was copied.
    pub fn copy_selection(&self, masked: bool, cx: &mut App) -> bool {
        if !self.can_copy(masked) {
            return false;
        }
        match self.selected_text() {
            Some(sel) => {
                cx.write_to_clipboard(ClipboardItem::new_string(sel.to_string()));
                true
            }
            None => false,
        }
    }

    /// Copies the selection to the clipboard and deletes it; returns whether anything changed.
    pub fn cut_selection(&mut self, masked: bool, cx: &mut App) -> bool {
        self.copy_selection(masked, cx) && self.delete_selection()
    }

    /// Inserts clipboard text at the cursor (replacing the selection); returns whether the
    /// clipboard held text.
    pub fn paste_from_clipboard(&mut self, multiline: bool, cx: &mut App) -> bool {
        match cx.read_from_clipboard().and_then(|item| item.text()) {
            Some(pasted) => {
                self.paste_text(&pasted, multiline);
                true
            }
            None => false,
        }
    }

    /// Text currently in the primary selection, on Linux and FreeBSD.
    /// Other platforms have no primary selection.
    pub fn primary_text(cx: &App) -> Option<String> {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            cx.read_from_primary().and_then(|item| item.text())
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            let _ = cx;
            None
        }
    }

    /// Inserts the primary selection at the cursor. Read it before collapsing
    /// a selection that owns that primary.
    pub fn paste_primary(&mut self, multiline: bool, cx: &mut App) -> bool {
        match Self::primary_text(cx) {
            Some(pasted) => {
                self.paste_text(&pasted, multiline);
                true
            }
            None => false,
        }
    }

    /// Publishes a non-empty unmasked selection to the primary selection.
    /// Collapsing the selection does not clear it: the last selection stays
    /// available for middle-click paste.
    pub fn publish_primary(&self, masked: bool, cx: &mut App) {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            if masked {
                return;
            }
            if let Some(sel) = self.selected_text()
                && !sel.is_empty()
            {
                cx.write_to_primary(ClipboardItem::new_string(sel.to_string()));
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            let _ = (masked, cx);
        }
    }

    /// Inserts pasted text, normalising line endings (multiline) or flattening newlines to
    /// spaces (single-line fields).
    pub fn paste_text(&mut self, pasted: &str, multiline: bool) {
        let cleaned = if multiline {
            pasted.replace("\r\n", "\n")
        } else {
            pasted.replace(['\r', '\n'], " ")
        };
        self.insert_str(&cleaned);
    }

    // ---- input methods (UTF-16 offsets, as the platform reports them) ----------------

    /// The byte offset of UTF-16 offset `offset`.
    pub fn utf16_to_byte(&self, offset: usize) -> usize {
        let mut units = 0;
        for (i, ch) in self.text.char_indices() {
            if units >= offset {
                return i;
            }
            units += ch.len_utf16();
        }
        self.text.len()
    }

    /// The UTF-16 offset of byte offset `byte`.
    pub fn byte_to_utf16(&self, byte: usize) -> usize {
        let byte = self.clamp_boundary(byte);
        self.text[..byte].chars().map(char::len_utf16).sum()
    }

    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.byte_to_utf16(r.start)..self.byte_to_utf16(r.end)
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.utf16_to_byte(r.start)..self.utf16_to_byte(r.end)
    }

    /// The selection, and whether its caret end comes first.
    pub fn selection_utf16(&self) -> (Range<usize>, bool) {
        let range = self.cursor.min(self.anchor)..self.cursor.max(self.anchor);
        (self.range_to_utf16(&range), self.cursor < self.anchor)
    }

    pub fn marked_utf16(&self) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| self.range_to_utf16(m))
    }

    /// The text in a UTF-16 range, and the range actually available.
    pub fn text_for_utf16(&self, range: Range<usize>) -> (String, Range<usize>) {
        let bytes = self.range_from_utf16(&range);
        let adjusted = self.range_to_utf16(&bytes);
        (self.text[bytes].to_string(), adjusted)
    }

    /// Ends composition, keeping what was typed.
    pub fn unmark(&mut self) {
        self.marked = None;
    }

    /// An input method replaced `range` (default: the composing text, else the selection)
    /// with `new_text`. `mark` leaves it as text still being composed; `selected` is the
    /// selection inside `new_text` in UTF-16 units.
    pub fn replace_utf16(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        mark: bool,
        selected: Option<Range<usize>>,
    ) {
        let range = range
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.cursor.min(self.anchor)..self.cursor.max(self.anchor));
        let range = self.clamp_boundary(range.start)..self.clamp_boundary(range.end);
        // Each composition is one undo step: only its first change is remembered.
        if self.marked.is_none() {
            self.begin_edit(EditKind::Other);
        }
        self.text.replace_range(range.clone(), new_text);
        let end = range.start + new_text.len();
        self.marked = (mark && !new_text.is_empty()).then_some(range.start..end);
        match selected {
            Some(sel) => {
                let to_byte = |off: usize| -> usize {
                    let mut units = 0;
                    for (i, ch) in new_text.char_indices() {
                        if units >= off {
                            return i;
                        }
                        units += ch.len_utf16();
                    }
                    new_text.len()
                };
                self.anchor = range.start + to_byte(sel.start);
                self.cursor = range.start + to_byte(sel.end);
            }
            None => {
                self.cursor = end;
                self.anchor = end;
            }
        }
        self.end_edit(EditKind::Other);
        self.last_edit = None;
        self.mark_dirty();
    }

    /// The UTF-16 offset nearest a window point, once the text has been laid out.
    pub fn utf16_index_for_point(&self, pos: Point<Pixels>) -> Option<usize> {
        self.index_for_point(pos).map(|b| self.byte_to_utf16(b))
    }

    /// Where a UTF-16 range was painted, for placing the input method's candidate window.
    pub fn bounds_for_utf16(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        if !self.layout_ready.get() {
            return None;
        }
        let bytes = self.range_from_utf16(&range);
        let layout = self.layout.borrow();
        let start = layout.position_for_index(self.display_index(bytes.start))?;
        let end = layout
            .position_for_index(self.display_index(bytes.end))
            .unwrap_or(start);
        let h = layout.line_height();
        let width = if (end.y - start.y).abs() < px(1.0) {
            (end.x - start.x).max(px(1.0))
        } else {
            px(1.0)
        };
        Some(Bounds {
            origin: start,
            size: size(width, h),
        })
    }

    fn mark_dirty(&mut self) {
        self.layout_ready.set(false);
        self.preferred_x = None;
        self.needs_reveal.set(true);
    }

    fn clamp_boundary(&self, index: usize) -> usize {
        let mut i = index.min(self.text.len());
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn prev_char_boundary(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        let mut p = pos.min(self.text.len()) - 1;
        while !self.text.is_char_boundary(p) {
            p -= 1;
        }
        p
    }

    fn next_char_boundary(&self, pos: usize) -> usize {
        if pos >= self.text.len() {
            return self.text.len();
        }
        let mut p = pos + 1;
        while p < self.text.len() && !self.text.is_char_boundary(p) {
            p += 1;
        }
        p
    }

    fn is_word_char(ch: char) -> bool {
        ch.is_alphanumeric() || ch == '_'
    }

    fn prev_word_boundary(&self, pos: usize) -> usize {
        let mut p = pos.min(self.text.len());
        if p == 0 {
            return 0;
        }
        // Skip trailing whitespace
        while p > 0 {
            let prev = self.prev_char_boundary(p);
            let ch = self.text[prev..p].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            p = prev;
        }
        if p == 0 {
            return 0;
        }
        let prev = self.prev_char_boundary(p);
        let first_ch = self.text[prev..p].chars().next().unwrap_or(' ');
        let word = Self::is_word_char(first_ch);
        while p > 0 {
            let prev_i = self.prev_char_boundary(p);
            let ch = self.text[prev_i..p].chars().next().unwrap_or(' ');
            if ch.is_whitespace() || Self::is_word_char(ch) != word {
                break;
            }
            p = prev_i;
        }
        p
    }

    /// Where Ctrl+Backspace stops. A single space before the caret goes with
    /// the word ahead of it, but any wider gap — a run of spaces, a tab,
    /// indentation, a line break — is deleted on its own, so the text beyond it
    /// survives the keystroke. A line break takes every blank line behind it
    /// too, joining the caret's line straight onto the last line with text.
    fn delete_word_backward_boundary(&self, pos: usize) -> usize {
        let pos = self.clamp_boundary(pos);
        let before = &self.text[..pos];
        if before.ends_with('\n') {
            return before.trim_end().len();
        }
        let trimmed = before.trim_end_matches(|c: char| c.is_whitespace() && c != '\n');
        let gap = &before[trimmed.len()..];
        let word_ahead = trimmed
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace());
        if gap.is_empty() || (gap == " " && word_ahead) {
            self.prev_word_boundary(pos)
        } else {
            trimmed.len()
        }
    }

    fn next_word_boundary(&self, pos: usize) -> usize {
        let len = self.text.len();
        let mut p = pos.min(len);
        if p >= len {
            return len;
        }
        let first_ch = self.text[p..].chars().next().unwrap_or(' ');
        if !first_ch.is_whitespace() {
            let word = Self::is_word_char(first_ch);
            while p < len {
                let ch = self.text[p..].chars().next().unwrap_or(' ');
                if ch.is_whitespace() || Self::is_word_char(ch) != word {
                    break;
                }
                p = self.next_char_boundary(p);
            }
        }
        while p < len {
            let ch = self.text[p..].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            p = self.next_char_boundary(p);
        }
        p
    }

    fn line_start(&self, pos: usize) -> usize {
        let pos = self.clamp_boundary(pos);
        self.text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0)
    }

    fn line_end(&self, pos: usize) -> usize {
        let p = self.clamp_boundary(pos);
        self.text[p..]
            .find('\n')
            .map(|rel| p + rel)
            .unwrap_or(self.text.len())
    }

    fn set_cursor(&mut self, pos: usize, extend: bool) {
        self.cursor = self.clamp_boundary(pos);
        if !extend {
            self.anchor = self.cursor;
        }
        self.needs_reveal.set(true);
    }

    fn display_index(&self, buffer_ix: usize) -> usize {
        let buffer_ix = self.clamp_boundary(buffer_ix);
        if self.display_masked.get() {
            self.text[..buffer_ix].chars().count() * '•'.len_utf8()
        } else {
            buffer_ix.saturating_sub(self.display_start.get())
        }
    }

    fn buffer_index_from_display(&self, display_ix: usize) -> usize {
        if self.display_masked.get() {
            let chars = display_ix / '•'.len_utf8();
            self.text
                .char_indices()
                .nth(chars)
                .map(|(i, _)| i)
                .unwrap_or(self.text.len())
        } else {
            self.clamp_boundary(display_ix + self.display_start.get())
        }
    }

    /// Byte index under a window point from the last painted layout.
    /// `None` until that layout has been measured.
    pub fn index_for_point(&self, pos: Point<Pixels>) -> Option<usize> {
        if !self.layout_ready.get() {
            return None;
        }
        let layout = self.layout.borrow();
        let raw = match layout.index_for_position(pos) {
            Ok(i) | Err(i) => i,
        };
        drop(layout);
        Some(self.buffer_index_from_display(raw))
    }

    pub fn place_cursor(&mut self, index: usize, extend: bool) {
        self.preferred_x = None;
        self.set_cursor(index, extend);
        // The click is on text that is already on screen. Revealing here would
        // apply a scroll correction stored while the wheel moved the caret off
        // screen, and the field would jump under the pointer.
        self.needs_reveal.set(false);
    }

    /// Moves the active end of the selection. Returns whether it changed.
    pub fn extend_to(&mut self, index: usize) -> bool {
        let index = self.clamp_boundary(index);
        if self.cursor == index {
            return false;
        }
        self.preferred_x = None;
        self.cursor = index;
        true
    }

    /// The `unit` at `index`: nothing (`index..index`) for `Char`; for `Word`
    /// the word, punctuation run, or whitespace run there; for `Line` the
    /// logical line, not including its newline.
    pub fn unit_range_at(&self, index: usize, unit: SelectUnit) -> Range<usize> {
        let index = self.clamp_boundary(index);
        match unit {
            SelectUnit::Char => index..index,
            SelectUnit::Word => self.word_range_at(index),
            SelectUnit::Line => self.line_start(index)..self.line_end(index),
        }
    }

    fn word_range_at(&self, index: usize) -> Range<usize> {
        let len = self.text.len();
        if len == 0 {
            return 0..0;
        }
        let mut ix = index;
        if ix == len {
            ix = self.prev_char_boundary(ix);
        }
        let ch = self.text[ix..].chars().next().unwrap_or(' ');
        let class = |c: char| -> u8 {
            if c.is_whitespace() {
                0
            } else if Self::is_word_char(c) {
                1
            } else {
                2
            }
        };
        let want = class(ch);
        let mut start = ix;
        while start > 0 {
            let prev = self.prev_char_boundary(start);
            let pch = self.text[prev..start].chars().next().unwrap_or(' ');
            if class(pch) != want {
                break;
            }
            start = prev;
        }
        let mut end = self.next_char_boundary(ix);
        while end < len {
            let nch = self.text[end..].chars().next().unwrap_or(' ');
            if class(nch) != want {
                break;
            }
            end = self.next_char_boundary(end);
        }
        start..end
    }

    /// Selects from `anchor` to `cursor` the way a click does, without
    /// scrolling to the caret. Returns whether the selection changed.
    pub fn select_range(&mut self, anchor: usize, cursor: usize) -> bool {
        let anchor = self.clamp_boundary(anchor);
        let cursor = self.clamp_boundary(cursor);
        if self.anchor == anchor && self.cursor == cursor {
            return false;
        }
        self.preferred_x = None;
        self.anchor = anchor;
        self.cursor = cursor;
        true
    }

    /// Selects the word, punctuation run, or whitespace run at `index`.
    pub fn select_word_at(&mut self, index: usize) {
        let r = self.unit_range_at(index, SelectUnit::Word);
        self.select_range(r.start, r.end);
    }

    /// Selects the logical line at `index`, not including its newline.
    pub fn select_line_at(&mut self, index: usize) {
        let r = self.unit_range_at(index, SelectUnit::Line);
        self.select_range(r.start, r.end);
    }

    /// A click at `index`: places the caret (`Char`, moving only the caret
    /// with `extend`) or selects the word or line there. Returns what a drag
    /// from here grows from (see [`Self::drag_select`]).
    pub fn click_select(&mut self, index: usize, unit: SelectUnit, extend: bool) -> Range<usize> {
        match unit {
            SelectUnit::Char => {
                self.place_cursor(index, extend);
                self.anchor..self.anchor
            }
            _ => {
                let r = self.unit_range_at(index, unit);
                self.select_range(r.start, r.end);
                r
            }
        }
    }

    /// Grows a drag selection that began on `origin` to take in the `unit`
    /// at `index`, keeping the end of `origin` away from the pointer as the
    /// anchor. Returns whether the selection changed.
    pub fn drag_select(&mut self, origin: &Range<usize>, index: usize, unit: SelectUnit) -> bool {
        let target = self.unit_range_at(index, unit);
        if target.start < origin.start {
            self.select_range(origin.end, target.start)
        } else {
            self.select_range(origin.start, target.end.max(origin.end))
        }
    }

    /// Whether [`Self::move_text`] would change anything: the source holds
    /// text, and the drop is outside it (a copy may also go right at either
    /// edge).
    pub fn can_move_text(&self, source: &Range<usize>, dest: usize, copy: bool) -> bool {
        let inside = if copy {
            source.start < dest && dest < source.end
        } else {
            source.start <= dest && dest <= source.end
        };
        !source.is_empty() && source.end <= self.text.len() && !inside
    }

    /// Moves the text in `source` to `dest` (both byte offsets in the current
    /// text), or with `copy` inserts a copy of it there, as one undoable edit,
    /// and selects it in its new place. Returns false, changing nothing, when
    /// the drop would not change the text: an empty source, or a move onto
    /// itself.
    pub fn move_text(&mut self, source: Range<usize>, dest: usize, copy: bool) -> bool {
        let source = self.clamp_boundary(source.start)..self.clamp_boundary(source.end);
        let dest = self.clamp_boundary(dest);
        if !self.can_move_text(&source, dest, copy) {
            return false;
        }
        let moved = self.text[source.clone()].to_string();
        self.begin_edit(EditKind::Other);
        self.marked = None;
        let start = if copy || dest < source.start {
            if !copy {
                self.text.replace_range(source, "");
            }
            self.text.insert_str(dest, &moved);
            dest
        } else {
            self.text.insert_str(dest, &moved);
            self.text.replace_range(source, "");
            dest - moved.len()
        };
        self.anchor = start;
        self.cursor = start + moved.len();
        self.mark_dirty();
        self.end_edit(EditKind::Other);
        true
    }

    pub fn delete_selection(&mut self) -> bool {
        if self.selection().is_none() {
            return false;
        }
        self.begin_edit(EditKind::Other);
        self.delete_selection_raw();
        self.end_edit(EditKind::Other);
        true
    }

    fn delete_selection_raw(&mut self) -> bool {
        let Some(range) = self.selection() else {
            return false;
        };
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = range.start;
        self.mark_dirty();
        true
    }

    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() && self.selection().is_none() {
            return;
        }
        // One typed character joins the run of typing before it, breaking at the start
        // of each new word; anything longer (a paste) is a step of its own.
        let typed = s.chars().count() == 1 && self.selection().is_none();
        let starts_word = typed
            && !s.starts_with(char::is_whitespace)
            && self.text[..self.cursor].ends_with(char::is_whitespace);
        let kind = if typed && !starts_word {
            EditKind::Typing
        } else {
            EditKind::Other
        };
        self.begin_edit(kind);
        self.delete_selection_raw();
        if !s.is_empty() {
            self.text.insert_str(self.cursor, s);
            self.cursor += s.len();
            self.anchor = self.cursor;
        }
        self.mark_dirty();
        self.end_edit(if typed {
            EditKind::Typing
        } else {
            EditKind::Other
        });
    }

    pub fn wrap_selection(&mut self, prefix: &str, suffix: &str, placeholder: &str) {
        self.begin_edit(EditKind::Other);
        self.end_edit(EditKind::Other);
        if let Some(sel) = self.selection() {
            let inner = self.text[sel.clone()].to_string();
            let replacement = format!("{prefix}{inner}{suffix}");
            self.text.replace_range(sel.clone(), &replacement);
            self.anchor = sel.start + prefix.len();
            self.cursor = self.anchor + inner.len();
        } else {
            let start = self.cursor;
            let replacement = format!("{prefix}{placeholder}{suffix}");
            self.text.insert_str(start, &replacement);
            self.anchor = start + prefix.len();
            self.cursor = self.anchor + placeholder.len();
        }
        self.mark_dirty();
    }

    pub fn prefix_current_line(&mut self, prefix: &str) {
        self.begin_edit(EditKind::Other);
        self.end_edit(EditKind::Other);
        let start = self.line_start(self.cursor);
        self.text.insert_str(start, prefix);
        if self.cursor >= start {
            self.cursor += prefix.len();
        }
        if self.anchor >= start {
            self.anchor += prefix.len();
        }
        self.mark_dirty();
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() || self.cursor == 0 {
            return;
        }
        self.begin_edit(EditKind::Deleting);
        let prev = self.prev_char_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = prev;
        self.mark_dirty();
        self.end_edit(EditKind::Deleting);
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() || self.cursor >= self.text.len() {
            return;
        }
        // Forward deletes leave the caret still, so they never merge into a run.
        self.begin_edit(EditKind::Other);
        let next = self.next_char_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        self.anchor = self.cursor;
        self.mark_dirty();
        self.end_edit(EditKind::Other);
    }

    pub fn delete_word_backward(&mut self) {
        if self.delete_selection() || self.cursor == 0 {
            return;
        }
        self.begin_edit(EditKind::Other);
        let prev = self.delete_word_backward_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = prev;
        self.mark_dirty();
        self.end_edit(EditKind::Other);
    }

    pub fn delete_word_forward(&mut self) {
        if self.delete_selection() || self.cursor >= self.text.len() {
            return;
        }
        self.begin_edit(EditKind::Other);
        let next = self.next_word_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        self.anchor = self.cursor;
        self.mark_dirty();
        self.end_edit(EditKind::Other);
    }

    pub fn move_left(&mut self, extend: bool) {
        self.preferred_x = None;
        if !extend && let Some(range) = self.selection() {
            self.set_cursor(range.start, false);
            return;
        }
        let next = self.prev_char_boundary(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        self.preferred_x = None;
        if !extend && let Some(range) = self.selection() {
            self.set_cursor(range.end, false);
            return;
        }
        let next = self.next_char_boundary(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_word_left(&mut self, extend: bool) {
        self.preferred_x = None;
        let next = self.prev_word_boundary(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        self.preferred_x = None;
        let next = self.next_word_boundary(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_home(&mut self, extend: bool, whole_doc: bool) {
        self.preferred_x = None;
        if whole_doc {
            self.set_cursor(0, extend);
            return;
        }
        let logical = self.line_start(self.cursor);
        // First Home stops at the wrapped line; the next goes to the hard line.
        if let Some(visual) = self.visual_line_edge(true)
            && self.cursor != visual
        {
            self.set_cursor(visual, extend);
            return;
        }
        self.set_cursor(logical, extend);
    }

    pub fn move_end(&mut self, extend: bool, whole_doc: bool) {
        self.preferred_x = None;
        if whole_doc {
            self.set_cursor(self.text.len(), extend);
            return;
        }
        let logical = self.line_end(self.cursor);
        if let Some(visual) = self.visual_line_edge(false)
            && self.cursor != visual
        {
            self.set_cursor(visual, extend);
            return;
        }
        self.set_cursor(logical, extend);
    }

    pub fn move_vertical(&mut self, dir: isize, extend: bool) {
        let cur_start = self.line_start(self.cursor);
        let col_chars = self.text[cur_start..self.cursor].chars().count();

        if dir < 0 {
            if cur_start == 0 {
                self.set_cursor(0, extend);
                return;
            }
            let prev_end = cur_start - 1;
            let prev_start = self.line_start(prev_end);
            let target = prev_start
                + self.text[prev_start..prev_end]
                    .char_indices()
                    .nth(col_chars)
                    .map(|(i, _)| i)
                    .unwrap_or(prev_end - prev_start);
            self.set_cursor(target, extend);
        } else {
            let cur_end = self.line_end(self.cursor);
            if cur_end >= self.text.len() {
                self.set_cursor(self.text.len(), extend);
                return;
            }
            let next_start = cur_end + 1;
            let next_end = self.line_end(next_start);
            let target = next_start
                + self.text[next_start..next_end]
                    .char_indices()
                    .nth(col_chars)
                    .map(|(i, _)| i)
                    .unwrap_or(next_end - next_start);
            self.set_cursor(target, extend);
        }
    }

    /// Moves to the wrapped line above or below, keeping a stable window x.
    /// Returns false when the last frame has no layout yet.
    pub fn move_visual(&mut self, dir: isize, extend: bool) -> bool {
        if dir == 0 || !self.layout_ready.get() {
            return false;
        }
        let display_cursor = self.display_index(self.cursor);
        let layout = self.layout.borrow();
        let Some(caret) = layout.position_for_index(display_cursor) else {
            return false;
        };
        let line_h = layout.line_height();
        let x = self.preferred_x.unwrap_or(caret.x);
        let y = caret.y + line_h * (dir as f32) + line_h * 0.5;
        let raw = match layout.index_for_position(point(x, y)) {
            Ok(i) | Err(i) => i,
        };
        drop(layout);
        let buf_ix = self.buffer_index_from_display(raw);
        self.preferred_x = Some(x);
        self.set_cursor(buf_ix, extend);
        true
    }

    fn visual_line_edge(&self, at_start: bool) -> Option<usize> {
        if !self.layout_ready.get() {
            return None;
        }
        let display_cursor = self.display_index(self.cursor);
        let layout = self.layout.borrow();
        let caret = layout.position_for_index(display_cursor)?;
        let line_h = layout.line_height();
        let bounds = layout.bounds();
        let y = caret.y + line_h * 0.5;
        let x = if at_start {
            bounds.left() - px(1.0)
        } else {
            bounds.right() + px(4096.0)
        };
        let raw = match layout.index_for_position(point(x, y)) {
            Ok(i) | Err(i) => i,
        };
        drop(layout);
        Some(self.buffer_index_from_display(raw))
    }

    pub fn handle_keystroke(
        &mut self,
        ks: &Keystroke,
        multiline: bool,
        masked: bool,
        cx: &mut App,
    ) -> InputKeyOutcome {
        let ctrl_or_cmd = ks.modifiers.control || ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        let key_owned = canonical_key(&ks.key);
        let key = key_owned.as_str();

        if key == "escape" || key == "tab" {
            return InputKeyOutcome::Ignored;
        }
        if ctrl_or_cmd && key == "k" {
            return InputKeyOutcome::Ignored;
        }

        // Shift+Delete cuts; it must win over the plain Delete arm.
        if shift && !ctrl_or_cmd && key == "delete" {
            if !self.cut_selection(masked, cx) {
                self.delete_forward();
            }
            return InputKeyOutcome::Consumed;
        }
        if key == "insert" && !ctrl_or_cmd && shift {
            self.paste_from_clipboard(multiline, cx);
            return InputKeyOutcome::Consumed;
        }
        if ctrl_or_cmd && key == "insert" {
            self.copy_selection(masked, cx);
            return InputKeyOutcome::Consumed;
        }

        if ctrl_or_cmd {
            match key {
                "a" => {
                    self.select_all();
                    return InputKeyOutcome::Consumed;
                }
                "z" => {
                    if shift {
                        self.redo();
                    } else {
                        self.undo();
                    }
                    return InputKeyOutcome::Consumed;
                }
                "y" => {
                    self.redo();
                    return InputKeyOutcome::Consumed;
                }
                "c" => {
                    self.copy_selection(masked, cx);
                    return InputKeyOutcome::Consumed;
                }
                "x" => {
                    self.cut_selection(masked, cx);
                    return InputKeyOutcome::Consumed;
                }
                "v" => {
                    self.paste_from_clipboard(multiline, cx);
                    return InputKeyOutcome::Consumed;
                }
                "backspace" | "w" => {
                    self.delete_word_backward();
                    return InputKeyOutcome::Consumed;
                }
                "delete" => {
                    self.delete_word_forward();
                    return InputKeyOutcome::Consumed;
                }
                "left" => {
                    self.move_word_left(shift);
                    return InputKeyOutcome::Consumed;
                }
                "right" => {
                    self.move_word_right(shift);
                    return InputKeyOutcome::Consumed;
                }
                "up" if multiline => {
                    self.preferred_x = None;
                    self.move_vertical(-1, shift);
                    return InputKeyOutcome::Consumed;
                }
                "down" if multiline => {
                    self.preferred_x = None;
                    self.move_vertical(1, shift);
                    return InputKeyOutcome::Consumed;
                }
                "home" => {
                    self.move_home(shift, true);
                    return InputKeyOutcome::Consumed;
                }
                "end" => {
                    self.move_end(shift, true);
                    return InputKeyOutcome::Consumed;
                }
                "enter" => {
                    return InputKeyOutcome::Submit;
                }
                _ => {}
            }
        }

        match key {
            "backspace" => {
                self.backspace();
                InputKeyOutcome::Consumed
            }
            "delete" => {
                self.delete_forward();
                InputKeyOutcome::Consumed
            }
            "left" => {
                self.move_left(shift);
                InputKeyOutcome::Consumed
            }
            "right" => {
                self.move_right(shift);
                InputKeyOutcome::Consumed
            }
            "up" if multiline => {
                if !self.move_visual(-1, shift) {
                    self.move_vertical(-1, shift);
                }
                InputKeyOutcome::Consumed
            }
            "down" if multiline => {
                if !self.move_visual(1, shift) {
                    self.move_vertical(1, shift);
                }
                InputKeyOutcome::Consumed
            }
            "home" => {
                self.move_home(shift, false);
                InputKeyOutcome::Consumed
            }
            "end" => {
                self.move_end(shift, false);
                InputKeyOutcome::Consumed
            }
            "enter" => {
                if multiline {
                    self.insert_str("\n");
                    InputKeyOutcome::Consumed
                } else {
                    InputKeyOutcome::Submit
                }
            }
            _ => {
                if !ctrl_or_cmd
                    && !ks.modifiers.alt
                    && let Some(ch_str) = &ks.key_char
                    && !ch_str.chars().all(|c| c.is_control())
                {
                    let to_insert = if multiline {
                        ch_str.clone()
                    } else {
                        ch_str.replace(['\r', '\n'], "")
                    };
                    if !to_insert.is_empty() {
                        self.insert_str(&to_insert);
                        return InputKeyOutcome::Consumed;
                    }
                }
                InputKeyOutcome::Ignored
            }
        }
    }

    pub fn render_content(
        &self,
        placeholder: &str,
        focused: bool,
        masked: bool,
        multiline: bool,
        font_size: f32,
        line_height: f32,
        theme: &FilamentTheme,
    ) -> Stateful<Div> {
        self.render_in(
            placeholder,
            focused,
            masked,
            multiline,
            font_size,
            line_height,
            theme,
            None,
        )
    }

    /// `scroll` reveals the caret in a multiline field. Single-line fields
    /// scroll horizontally on an internal handle.
    #[allow(clippy::too_many_arguments)]
    pub fn render_in(
        &self,
        placeholder: &str,
        focused: bool,
        masked: bool,
        multiline: bool,
        font_size: f32,
        line_height: f32,
        theme: &FilamentTheme,
        scroll: Option<ScrollHandle>,
    ) -> Stateful<Div> {
        self.render_part(
            0,
            placeholder,
            focused,
            masked,
            multiline,
            font_size,
            line_height,
            theme,
            scroll,
        )
    }

    /// A single-line field that paints only the text from byte `start` on, for a
    /// caller that shows what comes before it another way (Mail's recipient
    /// chips). Clicks and the input method's bounds still map to offsets in the
    /// whole text. The caret shows while it is at or after `start`, and the
    /// placeholder only while the whole text is empty.
    pub fn render_from(
        &self,
        start: usize,
        placeholder: &str,
        focused: bool,
        font_size: f32,
        line_height: f32,
        theme: &FilamentTheme,
    ) -> Stateful<Div> {
        let start = self.clamp_boundary(start);
        self.render_part(
            start,
            placeholder,
            focused && self.cursor >= start,
            false,
            false,
            font_size,
            line_height,
            theme,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_part(
        &self,
        start: usize,
        placeholder: &str,
        focused: bool,
        masked: bool,
        multiline: bool,
        font_size: f32,
        line_height: f32,
        theme: &FilamentTheme,
        scroll: Option<ScrollHandle>,
    ) -> Stateful<Div> {
        let font_size = f32::from(theme.sz(font_size));
        let line_height = theme.sf(line_height);
        let start = if masked { 0 } else { start };
        self.display_masked.set(masked);
        self.display_start.set(start);
        self.layout_ready.set(false);
        if self.text.is_empty() && !focused {
            return div()
                .id("text-field-body")
                .w_full()
                .text_color(theme.mute)
                .text_size(px(font_size))
                .line_height(px(line_height))
                .child(placeholder.to_string());
        }

        let (display_text, disp_cursor, disp_anchor): (String, usize, usize) = if masked {
            let bullet = '•';
            let blen = bullet.len_utf8();
            let char_total = self.text.chars().count();
            let c_idx = self.text[..self.cursor].chars().count();
            let a_idx = self.text[..self.anchor].chars().count();
            (
                std::iter::repeat_n(bullet, char_total).collect(),
                c_idx * blen,
                a_idx * blen,
            )
        } else {
            (
                self.text[start..].to_string(),
                self.cursor.saturating_sub(start),
                self.anchor.saturating_sub(start),
            )
        };

        let sel_range = if disp_cursor == disp_anchor {
            None
        } else {
            let mut start = disp_cursor.min(disp_anchor).min(display_text.len());
            let mut end = disp_cursor.max(disp_anchor).min(display_text.len());
            while start > 0 && !display_text.is_char_boundary(start) {
                start -= 1;
            }
            while end > start && !display_text.is_char_boundary(end) {
                end -= 1;
            }
            (start < end).then_some(start..end)
        };

        let marked_range = self
            .marked
            .as_ref()
            .filter(|_| !masked)
            .filter(|m| m.start >= start)
            .map(|m| m.start - start..m.end - start)
            .filter(|m| m.end <= display_text.len());
        let mut styled = StyledText::new(display_text);
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        if let Some(m) = marked_range {
            // Text still being composed is underlined.
            highlights.push((
                m,
                HighlightStyle {
                    underline: Some(gpui::UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(theme.ink),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            ));
        }
        if let Some(sel) = sel_range {
            highlights.push((
                sel,
                HighlightStyle {
                    background_color: Some(theme.selection_bg),
                    ..Default::default()
                },
            ));
        }
        if !highlights.is_empty() {
            highlights.sort_by_key(|(r, _)| r.start);
            // Highlights must not overlap; a selection inside composing text wins.
            let mut clean: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
            for (r, st) in highlights {
                if let Some((last, _)) = clean.last()
                    && r.start < last.end
                {
                    continue;
                }
                clean.push((r, st));
            }
            styled = styled.with_highlights(clean);
        }
        let layout_handle = styled.layout().clone();
        *self.layout.borrow_mut() = layout_handle.clone();

        let ready = Rc::clone(&self.layout_ready);
        let needs_reveal = Rc::clone(&self.needs_reveal);
        let reveal_scroll = if multiline {
            scroll
        } else {
            Some(self.h_scroll.clone())
        };
        let caret_color = theme.sig;
        let layout_for_reveal = layout_handle.clone();
        let layout_for_paint = layout_handle;

        let mut frame = div()
            .id("text-field-body")
            .w_full()
            .min_w_0()
            .relative()
            .text_color(theme.ink)
            .text_size(px(font_size))
            .line_height(px(line_height))
            .font_weight(FontWeight::NORMAL);
        if multiline {
            // A definite width plus normal whitespace is what lets a long line wrap
            // instead of stretching the composer.
            frame = frame.whitespace_normal().min_h(px(line_height));
        } else {
            frame = frame
                .whitespace_nowrap()
                .overflow_x_scroll()
                .track_scroll(&self.h_scroll);
        }

        // A focused empty field still names itself: the caret sits at the start of
        // the placeholder, which goes as soon as something is typed.
        let placeholder_hint = self.text.is_empty().then(|| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .text_color(theme.mute)
                .child(placeholder.to_string())
        });
        frame.child(styled).children(placeholder_hint).child(
            canvas(
                move |_bounds, window, _cx| {
                    ready.set(true);
                    if focused
                        && needs_reveal.get()
                        && let Some(scroll) = reveal_scroll.as_ref()
                    {
                        match reveal_caret(&layout_for_reveal, disp_cursor, scroll, !multiline) {
                            // The parent already positioned this frame with the old
                            // offset. One more frame paints the correction. Clearing
                            // the flag first keeps that frame from scrolling again.
                            Reveal::Scrolled => {
                                needs_reveal.set(false);
                                window.request_animation_frame();
                            }
                            Reveal::Shown => needs_reveal.set(false),
                            Reveal::Pending => {}
                        }
                    }
                },
                move |_bounds, _, window, _cx| {
                    if !focused {
                        return;
                    }
                    let origin = layout_for_paint
                        .position_for_index(disp_cursor)
                        .unwrap_or_else(|| layout_for_paint.bounds().origin);
                    let h = layout_for_paint.line_height();
                    window.paint_quad(fill(
                        caret_bounds(origin, h, window.scale_factor()),
                        caret_color,
                    ));
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

enum Reveal {
    /// Caret is inside the viewport, or it was already as close as the offset allows.
    Shown,
    /// `ScrollHandle::set_offset` changed. The current frame already used the old offset.
    Scrolled,
    /// Layout or viewport is not ready. Try again on a later frame.
    Pending,
}

fn reveal_caret(
    layout: &TextLayout,
    index: usize,
    scroll: &ScrollHandle,
    horizontal: bool,
) -> Reveal {
    let Some(pos) = layout.position_for_index(index) else {
        return Reveal::Pending;
    };
    let viewport = scroll.bounds();
    if viewport.size.width <= px(0.0) || viewport.size.height <= px(0.0) {
        return Reveal::Pending;
    }
    let mut offset = scroll.offset();
    let before = offset;
    if horizontal {
        let caret_right = pos.x + px(2.0);
        if pos.x < viewport.left() + px(2.0) {
            offset.x += viewport.left() + px(2.0) - pos.x;
        } else if caret_right > viewport.right() {
            offset.x -= caret_right - viewport.right();
        }
    } else {
        let line_h = layout.line_height();
        let caret_bottom = pos.y + line_h;
        if pos.y < viewport.top() {
            offset.y += viewport.top() - pos.y;
        } else if caret_bottom > viewport.bottom() {
            offset.y -= caret_bottom - viewport.bottom();
        }
    }
    if (offset.x - before.x).abs() > px(0.5) || (offset.y - before.y).abs() > px(0.5) {
        scroll.set_offset(offset);
        Reveal::Scrolled
    } else {
        Reveal::Shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_str(buf: &mut TextBuffer, s: &str) {
        for ch in s.chars() {
            buf.insert_str(&ch.to_string());
        }
    }

    #[test]
    fn undo_walks_back_word_by_word_and_redo_returns() {
        let mut buf = TextBuffer::new();
        type_str(&mut buf, "hello big world");
        assert_eq!(buf.as_str(), "hello big world");
        assert!(buf.undo());
        assert_eq!(buf.as_str(), "hello big ");
        assert!(buf.undo());
        assert_eq!(buf.as_str(), "hello ");
        assert!(buf.undo());
        assert_eq!(buf.as_str(), "");
        assert!(!buf.undo());
        assert!(buf.redo());
        assert_eq!(buf.as_str(), "hello ");
        // A new edit drops what could have been redone.
        type_str(&mut buf, "x");
        assert!(!buf.redo());
    }

    #[test]
    fn a_run_of_backspaces_and_a_paste_are_each_one_step() {
        let mut buf = TextBuffer::from_text("abcdef");
        buf.backspace();
        buf.backspace();
        buf.backspace();
        assert_eq!(buf.as_str(), "abc");
        buf.paste_text("XYZ", false);
        assert_eq!(buf.as_str(), "abcXYZ");
        buf.undo();
        assert_eq!(buf.as_str(), "abc");
        buf.undo();
        assert_eq!(buf.as_str(), "abcdef");
    }

    #[test]
    fn text_painted_from_an_offset_maps_back_to_the_whole_text() {
        let buf = TextBuffer::from_text("ann@x.org, bo");
        buf.display_start.set(11);
        assert_eq!(buf.display_index(13), 2);
        assert_eq!(
            buf.display_index(3),
            0,
            "before the painted part: its start"
        );
        assert_eq!(buf.buffer_index_from_display(1), 12);
        assert_eq!(buf.buffer_index_from_display(40), 13);
    }

    #[test]
    fn setting_text_starts_a_new_history() {
        let mut buf = TextBuffer::new();
        type_str(&mut buf, "draft");
        buf.set_text("restored");
        assert!(!buf.undo());
        assert_eq!(buf.as_str(), "restored");
    }

    #[test]
    fn composing_replaces_the_marked_text_and_commits_as_one_step() {
        let mut buf = TextBuffer::from_text("ab");
        buf.replace_utf16(None, "に", true, None);
        assert_eq!(buf.as_str(), "abに");
        assert_eq!(buf.marked_utf16(), Some(2..3));
        buf.replace_utf16(None, "日本", true, None);
        assert_eq!(buf.as_str(), "ab日本");
        buf.replace_utf16(None, "日本語", false, None);
        assert_eq!(buf.as_str(), "ab日本語");
        assert_eq!(buf.marked_utf16(), None);
        assert!(buf.undo());
        assert_eq!(buf.as_str(), "ab");
    }

    #[test]
    fn utf16_offsets_count_astral_characters_as_two() {
        let mut buf = TextBuffer::from_text("a😀b");
        let (range, _) = buf.selection_utf16();
        assert_eq!(range, 4..4);
        let (text, adjusted) = buf.text_for_utf16(1..3);
        assert_eq!(text, "😀");
        assert_eq!(adjusted, 1..3);
        buf.replace_utf16(Some(1..3), "-", false, None);
        assert_eq!(buf.as_str(), "a-b");
    }

    /// Presses Ctrl+Backspace until the buffer is empty, recording each result.
    fn word_deletes(text: &str) -> Vec<String> {
        let mut buf = TextBuffer::from_text(text);
        buf.move_end(false, true);
        let mut steps = Vec::new();
        while !buf.is_empty() {
            buf.delete_word_backward();
            steps.push(buf.as_str().to_owned());
        }
        steps
    }

    #[test]
    fn a_word_delete_takes_one_space_with_the_word_but_stops_at_a_wider_gap() {
        assert_eq!(word_deletes("hello world"), ["hello ", ""]);
        assert_eq!(
            word_deletes("hello   world   "),
            ["hello   world", "hello   ", "hello", ""]
        );
        assert_eq!(word_deletes("a\tb"), ["a\t", "a", ""]);
    }

    #[test]
    fn a_word_delete_stops_at_indentation_and_line_breaks() {
        assert_eq!(
            word_deletes("foo\n    bar"),
            ["foo\n    ", "foo\n", "foo", ""]
        );
        assert_eq!(word_deletes("foo\n "), ["foo\n", "foo", ""]);
        assert_eq!(word_deletes("foo\r\nbar"), ["foo\r\n", "foo", ""]);
    }

    #[test]
    fn a_word_delete_at_a_line_start_takes_the_blank_lines_behind_it() {
        assert_eq!(word_deletes("foo\n\n\n"), ["foo", ""]);
        assert_eq!(word_deletes("foo\r\n\r\nbar"), ["foo\r\n\r\n", "foo", ""]);
        // Lines holding only stray spaces still read as blank.
        assert_eq!(
            word_deletes("foo  \n \n\n    bar"),
            ["foo  \n \n\n    ", "foo  \n \n\n", "foo", ""]
        );
    }

    #[test]
    fn paste_flattens_newlines_in_single_line_fields() {
        let mut buf = TextBuffer::from_text("to: ");
        buf.paste_text("a@example.com\r\nb@example.com\n", false);
        assert_eq!(buf.as_str(), "to: a@example.com  b@example.com ");
    }

    #[test]
    fn paste_normalises_crlf_in_multiline_fields_and_replaces_selection() {
        let mut buf = TextBuffer::from_text("hello world");
        buf.move_home(false, true);
        buf.move_word_right(true);
        buf.paste_text("one\r\ntwo ", true);
        assert_eq!(buf.as_str(), "one\ntwo world");
    }

    #[test]
    fn copy_needs_a_selection_and_an_unmasked_buffer() {
        let mut buf = TextBuffer::from_text("secret");
        assert!(!buf.can_copy(false));
        buf.select_all();
        assert!(buf.can_copy(false));
        assert!(!buf.can_copy(true));
        assert_eq!(buf.selected_text(), Some("secret"));
    }

    #[test]
    fn a_click_does_not_scroll_the_caret_back_into_view() {
        let mut buf = TextBuffer::from_text("hello world");
        assert!(
            buf.needs_reveal.get(),
            "loading text parks the caret at the end"
        );
        buf.place_cursor(1, false);
        assert!(!buf.needs_reveal.get());
        buf.extend_to(4);
        buf.select_word_at(0);
        buf.select_line_at(0);
        assert!(!buf.needs_reveal.get());
        buf.move_right(false);
        assert!(buf.needs_reveal.get());
        buf.place_cursor(0, true);
        assert!(!buf.needs_reveal.get());
        buf.insert_str("x");
        assert!(buf.needs_reveal.get());
    }

    #[test]
    fn caret_width_does_not_depend_on_subpixel_position() {
        for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0] {
            let expected_width = 1;
            let expected_height = (22.5_f32 * scale).round().max(1.0) as i32;
            for step in 0..32 {
                let x = 3.0 + step as f32 * 0.125;
                let y = 40.0 + step as f32 * 0.1;
                let bounds = caret_bounds(point(px(x), px(y)), px(22.5), scale);
                let left = f32::from(bounds.origin.x) * scale;
                let right = f32::from(bounds.origin.x + bounds.size.width) * scale;
                let top = f32::from(bounds.origin.y) * scale;
                let bottom = f32::from(bounds.origin.y + bounds.size.height) * scale;
                for edge in [left, right, top, bottom] {
                    assert!(
                        (edge - edge.round()).abs() < 1e-3,
                        "edge {edge} is off the pixel grid at scale {scale}"
                    );
                }
                assert_eq!(
                    (right - left).round() as i32,
                    expected_width,
                    "scale {scale}, x {x}"
                );
                assert_eq!(
                    (bottom - top).round() as i32,
                    expected_height,
                    "scale {scale}, y {y}"
                );
                // Stays within half a device pixel of the requested position.
                assert!((left - x * scale).abs() <= 0.5 + 1e-3);
            }
        }
    }

    #[test]
    fn arrow_key_names_canonicalize() {
        assert_eq!(canonical_key("Left"), "left");
        assert_eq!(canonical_key("arrowleft"), "left");
        assert_eq!(canonical_key("arrow_right"), "right");
        assert_eq!(canonical_key("KP_Up"), "up");
        assert_eq!(canonical_key("ArrowDown"), "down");
        assert_eq!(canonical_key("←"), "left");
    }

    #[test]
    fn drag_extends_a_selection_and_double_click_takes_a_word() {
        let mut buf = TextBuffer::from_text("hello world");
        buf.place_cursor(0, false);
        assert!(buf.extend_to(5));
        assert_eq!(buf.selected_text(), Some("hello"));
        assert!(!buf.extend_to(5));

        buf.select_word_at(1);
        assert_eq!(buf.selected_text(), Some("hello"));
        buf.select_word_at(5);
        assert_eq!(buf.selected_text(), Some(" "));

        let mut punct = TextBuffer::from_text("hello, world");
        punct.select_word_at(5);
        assert_eq!(punct.selected_text(), Some(","));
    }

    #[test]
    fn triple_click_selects_the_logical_line() {
        let mut buf = TextBuffer::from_text("ab\ncd");
        buf.select_line_at(0);
        assert_eq!(buf.selected_text(), Some("ab"));
        buf.select_line_at(4);
        assert_eq!(buf.selected_text(), Some("cd"));
    }

    #[test]
    fn a_drag_after_a_double_click_grows_by_whole_words() {
        let mut buf = TextBuffer::from_text("one two three four");
        let origin = buf.click_select(5, SelectUnit::Word, false);
        assert_eq!(buf.selected_text(), Some("two"));
        // Forward into "three": the anchor stays at the start of "two".
        assert!(buf.drag_select(&origin, 10, SelectUnit::Word));
        assert_eq!(buf.selected_text(), Some("two three"));
        assert_eq!((buf.anchor(), buf.cursor()), (4, 13));
        // Back into "one": the anchor flips to the end of "two".
        assert!(buf.drag_select(&origin, 1, SelectUnit::Word));
        assert_eq!(buf.selected_text(), Some("one two"));
        assert_eq!((buf.anchor(), buf.cursor()), (7, 0));
        // Back inside the first word: just that word again.
        assert!(buf.drag_select(&origin, 6, SelectUnit::Word));
        assert_eq!(buf.selected_text(), Some("two"));
        assert!(!buf.drag_select(&origin, 5, SelectUnit::Word));
    }

    #[test]
    fn a_drag_after_a_triple_click_grows_by_whole_lines() {
        let mut buf = TextBuffer::from_text("ab\ncd\nef");
        let origin = buf.click_select(4, SelectUnit::Line, false);
        assert_eq!(buf.selected_text(), Some("cd"));
        buf.drag_select(&origin, 7, SelectUnit::Line);
        assert_eq!(buf.selected_text(), Some("cd\nef"));
        buf.drag_select(&origin, 0, SelectUnit::Line);
        assert_eq!(buf.selected_text(), Some("ab\ncd"));
    }

    #[test]
    fn a_plain_drag_moves_the_caret_end_only() {
        let mut buf = TextBuffer::from_text("hello world");
        let origin = buf.click_select(6, SelectUnit::Char, false);
        assert_eq!(origin, 6..6);
        buf.drag_select(&origin, 2, SelectUnit::Char);
        assert_eq!(buf.selected_text(), Some("llo "));
        assert_eq!((buf.anchor(), buf.cursor()), (6, 2));
        // Shift+click keeps the anchor and moves only the caret.
        let origin = buf.click_select(11, SelectUnit::Char, true);
        assert_eq!(origin, 6..6);
        assert_eq!(buf.selected_text(), Some("world"));
    }

    #[test]
    fn moving_text_forward_and_back_selects_it_and_undoes_in_one_step() {
        let mut buf = TextBuffer::from_text("alpha beta gamma");
        // "beta " after "gamma".
        assert!(buf.move_text(6..11, 16, false));
        assert_eq!(buf.as_str(), "alpha gammabeta ");
        assert_eq!(buf.selected_text(), Some("beta "));
        assert!(buf.undo());
        assert_eq!(buf.as_str(), "alpha beta gamma");

        // "gamma" to the front.
        assert!(buf.move_text(11..16, 0, false));
        assert_eq!(buf.as_str(), "gammaalpha beta ");
        assert_eq!(buf.selected_text(), Some("gamma"));
        assert_eq!((buf.anchor(), buf.cursor()), (0, 5));
    }

    #[test]
    fn copying_text_leaves_the_source_in_place() {
        let mut buf = TextBuffer::from_text("ab cd");
        assert!(buf.move_text(0..2, 5, true));
        assert_eq!(buf.as_str(), "ab cdab");
        assert_eq!(buf.selected_text(), Some("ab"));
        // A copy dropped right at either edge of its source still duplicates it.
        assert!(buf.move_text(0..2, 2, true));
        assert_eq!(buf.as_str(), "abab cdab");
        assert_eq!((buf.anchor(), buf.cursor()), (2, 4));
    }

    #[test]
    fn dropping_text_onto_itself_changes_nothing() {
        let mut buf = TextBuffer::from_text("one two three");
        for dest in [4, 5, 7] {
            assert!(!buf.move_text(4..7, dest, false), "move to {dest}");
        }
        assert!(!buf.move_text(4..7, 5, true));
        assert!(!buf.move_text(3..3, 0, false));
        assert_eq!(buf.as_str(), "one two three");
        assert!(!buf.can_undo());
    }

    #[test]
    fn home_and_end_use_the_logical_line_before_layout_exists() {
        let mut buf = TextBuffer::from_text("abc\ndef");
        buf.move_home(false, false);
        buf.move_end(true, false);
        assert_eq!(buf.selected_text(), Some("def"));
        buf.move_home(false, true);
        buf.move_end(true, true);
        assert_eq!(buf.selected_text(), Some("abc\ndef"));
    }
}
