use crate::tokens::{FONT_MONO, FONT_SANS};
use gpui::{
    Context, CursorStyle, FontWeight, HighlightStyle, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render, SharedString,
    Styled, StyledText, TextLayout, Window, div, px,
};
use std::ops::Range;

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn word_range_at(s: &str, idx: usize) -> Range<usize> {
    let ix = clamp_char_boundary(s, idx);
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    let mut start = ix;
    for (pos, ch) in s[..ix].char_indices().rev() {
        if !is_word(ch) {
            break;
        }
        start = pos;
    }
    let mut end = ix;
    for (rel, ch) in s[ix..].char_indices() {
        if !is_word(ch) {
            break;
        }
        end = ix + rel + ch.len_utf8();
    }
    start..end
}

/// Interactive GPUI text element with click-drag selection, double-click word
/// selection, and triple-click full-block selection.
pub struct SelectableText {
    text: SharedString,
    selection: Option<Range<usize>>,
    anchor: Option<usize>,
    dragging: bool,
    last_layout: TextLayout,
    text_size: f32,
    line_height: f32,
    bold: bool,
    monospace: bool,
    text_color: Hsla,
    selection_bg: Hsla,
}

impl SelectableText {
    pub fn new(
        text: impl Into<SharedString>,
        text_color: Hsla,
        selection_bg: Hsla,
        text_size: f32,
        line_height: f32,
        bold: bool,
        monospace: bool,
    ) -> Self {
        Self {
            text: text.into(),
            selection: None,
            anchor: None,
            dragging: false,
            last_layout: TextLayout::default(),
            text_size,
            line_height,
            bold,
            monospace,
            text_color,
            selection_bg,
        }
    }

    pub fn update_theme(&mut self, text_color: Hsla, selection_bg: Hsla) {
        self.text_color = text_color;
        self.selection_bg = selection_bg;
    }

    pub fn selected_text(&self) -> Option<String> {
        let range = self.selection.as_ref()?;
        if range.start >= range.end || range.end > self.text.len() {
            return None;
        }
        Some(self.text[range.clone()].to_string())
    }

    pub fn has_selection(&self) -> bool {
        self.selected_text().is_some_and(|s| !s.is_empty())
    }

    /// Selects the whole block (context-menu "Select all").
    pub fn select_all(&mut self) {
        self.selection = (!self.text.is_empty()).then(|| 0..self.text.len());
        self.anchor = Some(0);
        self.dragging = false;
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.anchor = None;
        self.dragging = false;
    }

    fn index_for_point(&self, pos: gpui::Point<gpui::Pixels>) -> usize {
        let raw = match self.last_layout.index_for_position(pos) {
            Ok(i) | Err(i) => i,
        };
        clamp_char_boundary(&self.text, raw)
    }
}

impl Render for SelectableText {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut styled = StyledText::new(self.text.clone());
        if let Some(range) = &self.selection
            && range.start < range.end
            && range.end <= self.text.len()
        {
            styled = styled.with_highlights([(
                range.clone(),
                HighlightStyle {
                    background_color: Some(self.selection_bg),
                    ..Default::default()
                },
            )]);
        }
        self.last_layout = styled.layout().clone();

        let mut container = div()
            .w_full()
            .min_w_0()
            .cursor(CursorStyle::IBeam)
            .text_color(self.text_color)
            .text_size(px(self.text_size))
            .line_height(px(self.line_height))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                    let ix = this.index_for_point(ev.position);
                    if ev.click_count >= 3 {
                        this.selection = Some(0..this.text.len());
                        this.anchor = Some(0);
                        this.dragging = false;
                    } else if ev.click_count == 2 {
                        let wr = word_range_at(&this.text, ix);
                        this.anchor = Some(wr.start);
                        this.selection = Some(wr);
                        this.dragging = false;
                    } else {
                        this.anchor = Some(ix);
                        this.selection = None;
                        this.dragging = true;
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if !this.dragging {
                    return;
                }
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.dragging = false;
                    return;
                }
                let ix = this.index_for_point(ev.position);
                if let Some(a) = this.anchor {
                    let next = a.min(ix)..a.max(ix);
                    if this.selection.as_ref() != Some(&next) {
                        this.selection = Some(next);
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _w, _cx| {
                    this.dragging = false;
                }),
            )
            .child(styled);

        if self.bold {
            container = container.font_weight(FontWeight::SEMIBOLD);
        }
        container = container.font_family(if self.monospace {
            FONT_MONO
        } else {
            FONT_SANS
        });

        container
    }
}
