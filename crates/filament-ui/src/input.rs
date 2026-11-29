use crate::tokens::FilamentTheme;
use gpui::{
    App, Bounds, ClipboardItem, Div, FontWeight, HighlightStyle, Keystroke, Pixels, Point,
    ScrollHandle, Stateful, StyledText, TextLayout, canvas, div, fill, point, prelude::*, px,
    size,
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

pub struct TextBuffer {
    text: String,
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
            cursor: 0,
            anchor: 0,
            preferred_x: None,
            layout: RefCell::new(TextLayout::default()),
            layout_ready: Rc::new(Cell::new(false)),
            display_masked: Cell::new(false),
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

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.anchor = 0;
        self.mark_dirty();
    }

    pub fn set_text(&mut self, s: impl Into<String>) {
        self.text = s.into();
        let len = self.text.len();
        self.cursor = len;
        self.anchor = len;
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
            buffer_ix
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
            self.clamp_boundary(display_ix)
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

    /// Selects the word, punctuation run, or whitespace run at `index`.
    pub fn select_word_at(&mut self, index: usize) {
        let len = self.text.len();
        if len == 0 {
            self.place_cursor(0, false);
            return;
        }
        let mut ix = self.clamp_boundary(index);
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
        self.preferred_x = None;
        self.anchor = start;
        self.cursor = end;
    }

    /// Selects the logical line at `index`, not including its newline.
    pub fn select_line_at(&mut self, index: usize) {
        let index = self.clamp_boundary(index);
        self.preferred_x = None;
        self.anchor = self.line_start(index);
        self.cursor = self.line_end(index);
    }

    pub fn delete_selection(&mut self) -> bool {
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
        self.delete_selection();
        if s.is_empty() {
            return;
        }
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.anchor = self.cursor;
        self.mark_dirty();
    }

    pub fn wrap_selection(&mut self, prefix: &str, suffix: &str, placeholder: &str) {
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
        let prev = self.prev_char_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = prev;
        self.mark_dirty();
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() || self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_char_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        self.anchor = self.cursor;
        self.mark_dirty();
    }

    pub fn delete_word_backward(&mut self) {
        if self.delete_selection() || self.cursor == 0 {
            return;
        }
        let prev = self.prev_word_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = prev;
        self.mark_dirty();
    }

    pub fn delete_word_forward(&mut self) {
        if self.delete_selection() || self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_word_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        self.anchor = self.cursor;
        self.mark_dirty();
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
        let font_size = theme.sf(font_size);
        let line_height = theme.sf(line_height);
        self.display_masked.set(masked);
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
            (self.text.clone(), self.cursor, self.anchor)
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

        let mut styled = StyledText::new(display_text);
        if let Some(sel) = sel_range {
            styled = styled.with_highlights([(
                sel,
                HighlightStyle {
                    background_color: Some(theme.selection_bg),
                    ..Default::default()
                },
            )]);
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

        frame
            .child(styled)
            .child(
                canvas(
                    move |_bounds, window, _cx| {
                        ready.set(true);
                        if focused && needs_reveal.get()
                            && let Some(scroll) = reveal_scroll.as_ref()
                        {
                            match reveal_caret(&layout_for_reveal, disp_cursor, scroll, !multiline)
                            {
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
                            Bounds {
                                origin,
                                size: size(px(1.5), h),
                            },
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

fn reveal_caret(layout: &TextLayout, index: usize, scroll: &ScrollHandle, horizontal: bool) -> Reveal {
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
        assert!(buf.needs_reveal.get(), "loading text parks the caret at the end");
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
