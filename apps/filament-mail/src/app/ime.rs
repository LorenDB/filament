//! Input methods (Chinese, Japanese, Korean and other composed text) for the focused
//! text field. The platform asks the window's input handler for the text around the
//! caret and sends composed text to it; this maps those requests onto whichever
//! `TextBuffer` has focus.

use super::*;
use gpui::{Bounds, EntityInputHandler, UTF16Selection};
use std::ops::Range;

/// Control characters (a stray Enter or Tab arriving as text) never go into a field.
fn clean(text: &str, multiline: bool) -> String {
    text.chars()
        .filter(|c| !c.is_control() || (multiline && *c == '\n'))
        .collect()
}

impl EntityInputHandler for MailApp {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.active_buffer_mut()?.text_for_utf16(range);
        *adjusted = Some(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.active_buffer_mut()?.selection_utf16();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer_for(self.active_input)?.marked_utf16()
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        if let Some(buf) = self.active_buffer_mut() {
            buf.unmark();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.active_input;
        let text = clean(text, input.is_multiline());
        self.recipient_before_ime(range.is_none());
        let Some(buf) = self.active_buffer_mut() else {
            return;
        };
        if text.is_empty() && range.is_none() && buf.marked_utf16().is_none() {
            return;
        }
        buf.replace_utf16(range, &text, false, None);
        self.after_input_edit(input, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.active_input;
        let text = clean(new_text, input.is_multiline());
        self.recipient_before_ime(range.is_none());
        let Some(buf) = self.active_buffer_mut() else {
            return;
        };
        buf.replace_utf16(range, &text, true, new_selected_range);
        self.after_input_edit(input, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.active_input == ActiveInput::ComposeBody {
            return self.compose_body.bounds_for_utf16(range_utf16);
        }
        self.buffer_for(self.active_input)?.bounds_for_utf16(range_utf16)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.active_input == ActiveInput::ComposeBody {
            return Some(self.compose_body.utf16_index_for_point(point));
        }
        self.buffer_for(self.active_input)?.utf16_index_for_point(point)
    }
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn control_characters_do_not_enter_fields() {
        assert_eq!(clean("a\rb\tc", false), "abc");
        assert_eq!(clean("a\nb", false), "ab");
        assert_eq!(clean("a\nb", true), "a\nb");
        assert_eq!(clean("日本語", false), "日本語");
    }
}
