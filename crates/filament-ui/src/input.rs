use crate::tokens::FilamentTheme;
use gpui::{App, ClipboardItem, Div, FontWeight, Keystroke, div, prelude::*, px};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKeyOutcome {
    Consumed,
    Submit,
    Ignored,
}

#[derive(Debug, Clone, Default)]
pub struct TextBuffer {
    text: String,
    cursor: usize,
    anchor: usize,
}

impl TextBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_text(s: impl Into<String>) -> Self {
        let text = s.into();
        let len = text.len();
        Self {
            text,
            cursor: len,
            anchor: len,
        }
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
    }

    pub fn set_text(&mut self, s: impl Into<String>) {
        self.text = s.into();
        let len = self.text.len();
        self.cursor = len;
        self.anchor = len;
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
        self.text[..pos.min(self.text.len())]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0)
    }

    fn line_end(&self, pos: usize) -> usize {
        let p = pos.min(self.text.len());
        self.text[p..]
            .find('\n')
            .map(|rel| p + rel)
            .unwrap_or(self.text.len())
    }

    fn set_cursor(&mut self, pos: usize, extend: bool) {
        self.cursor = pos.min(self.text.len());
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some(range) = self.selection() else {
            return false;
        };
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = range.start;
        true
    }

    pub fn insert_str(&mut self, s: &str) {
        self.delete_selection();
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.anchor = self.cursor;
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
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() || self.cursor == 0 {
            return;
        }
        let prev = self.prev_char_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = prev;
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() || self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_char_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        self.anchor = self.cursor;
    }

    pub fn delete_word_backward(&mut self) {
        if self.delete_selection() || self.cursor == 0 {
            return;
        }
        let prev = self.prev_word_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = prev;
    }

    pub fn delete_word_forward(&mut self) {
        if self.delete_selection() || self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_word_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        self.anchor = self.cursor;
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some(range) = self.selection() {
            self.set_cursor(range.start, false);
            return;
        }
        let next = self.prev_char_boundary(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && let Some(range) = self.selection() {
            self.set_cursor(range.end, false);
            return;
        }
        let next = self.next_char_boundary(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_word_left(&mut self, extend: bool) {
        let next = self.prev_word_boundary(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        let next = self.next_word_boundary(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_home(&mut self, extend: bool, whole_doc: bool) {
        let target = if whole_doc {
            0
        } else {
            self.line_start(self.cursor)
        };
        self.set_cursor(target, extend);
    }

    pub fn move_end(&mut self, extend: bool, whole_doc: bool) {
        let target = if whole_doc {
            self.text.len()
        } else {
            self.line_end(self.cursor)
        };
        self.set_cursor(target, extend);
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

    pub fn handle_keystroke(
        &mut self,
        ks: &Keystroke,
        multiline: bool,
        masked: bool,
        cx: &mut App,
    ) -> InputKeyOutcome {
        let ctrl_or_cmd = ks.modifiers.control || ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        let key = ks.key.as_str();

        if key == "escape" || key == "tab" {
            return InputKeyOutcome::Ignored;
        }
        if ctrl_or_cmd && (key == "k" || key == "t") {
            return InputKeyOutcome::Ignored;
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
                self.move_vertical(-1, shift);
                InputKeyOutcome::Consumed
            }
            "down" if multiline => {
                self.move_vertical(1, shift);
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
    ) -> Div {
        if self.text.is_empty() && !focused {
            return div()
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
            Some(disp_cursor.min(disp_anchor)..disp_cursor.max(disp_anchor))
        };

        if !multiline {
            return Self::render_line_slice(
                &display_text,
                0,
                disp_cursor,
                sel_range,
                focused,
                font_size,
                line_height,
                theme,
            )
            .w_full()
            .overflow_hidden()
            .whitespace_nowrap();
        }

        let mut col = div().w_full().flex().flex_col();
        let mut offset = 0usize;
        for line in display_text.split('\n') {
            let line_end = offset + line.len();
            let line_sel = sel_range.as_ref().and_then(|sel| {
                let s = sel.start.max(offset);
                let e = sel.end.min(line_end);
                if s < e { Some(s..e) } else { None }
            });
            let cursor_on_line = disp_cursor >= offset && disp_cursor <= line_end;
            col = col.child(
                Self::render_line_slice(
                    line,
                    offset,
                    disp_cursor,
                    line_sel,
                    focused && cursor_on_line,
                    font_size,
                    line_height,
                    theme,
                )
                .min_h(px(line_height)),
            );
            offset = line_end + 1;
        }
        col
    }

    #[allow(clippy::too_many_arguments)]
    fn render_line_slice(
        line: &str,
        base_offset: usize,
        cursor: usize,
        sel_range: Option<Range<usize>>,
        show_caret: bool,
        font_size: f32,
        line_height: f32,
        theme: &FilamentTheme,
    ) -> Div {
        let caret = || {
            div()
                .w(px(1.5))
                .h(px(font_size + 2.0))
                .bg(theme.sig)
                .flex_shrink_0()
        };

        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .text_color(theme.ink)
            .text_size(px(font_size))
            .line_height(px(line_height))
            .font_weight(FontWeight::NORMAL);

        if let Some(sel) = sel_range {
            let rel_s = sel.start.saturating_sub(base_offset).min(line.len());
            let rel_e = sel.end.saturating_sub(base_offset).min(line.len());
            let before = &line[..rel_s];
            let selected = &line[rel_s..rel_e];
            let after = &line[rel_e..];

            if !before.is_empty() {
                row = row.child(before.to_string());
            }
            if !selected.is_empty() {
                row = row.child(
                    div()
                        .bg(theme.ink)
                        .text_color(theme.bg)
                        .child(selected.to_string()),
                );
            }
            if show_caret {
                row = row.child(caret());
            }
            if !after.is_empty() {
                row = row.child(after.to_string());
            }
        } else {
            let rel_c = cursor.saturating_sub(base_offset).min(line.len());
            let before = &line[..rel_c];
            let after = &line[rel_c..];
            if !before.is_empty() {
                row = row.child(before.to_string());
            }
            if show_caret {
                row = row.child(caret());
            }
            if !after.is_empty() {
                row = row.child(after.to_string());
            }
        }

        row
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
}
