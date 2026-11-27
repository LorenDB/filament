use crate::tokens::{FONT_BRAILLE, FilamentTheme, MARK, SPACE_4, SPACE_8, SPACE_12, SPACE_16};
use gpui::{
    AnyElement, Div, Hsla, SharedString, Stateful, div, prelude::*, px,
};

/// Line height of a button label. Leading elements (icons, the Braille spinner) use the
/// same box height so they centre on the label instead of shifting it.
pub const BUTTON_LINE_HEIGHT: f32 = 16.0;

/// Width of the box a Braille spinner glyph sits in, so the glyph can change frame
/// without the label beside it moving.
pub const SPINNER_BOX_WIDTH: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Secondary,
    Primary,
    Signal,
    Ghost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Idle,
    Active,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Error,
}

/// Adds Filament's 10px x 1px crop-mark corner brackets to a `relative()` panel.
/// Resting brackets are `line2`; focused brackets are `sig`; hovered brackets are `ink`.
pub fn with_crop_brackets(panel: Div, bracket_color: Hsla) -> Div {
    let arm = px(10.0);
    let t = px(1.0);
    panel
        .relative()
        // Top-left
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(arm)
                .h(t)
                .bg(bracket_color),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(t)
                .h(arm)
                .bg(bracket_color),
        )
        // Top-right
        .child(
            div()
                .absolute()
                .top_0()
                .right_0()
                .w(arm)
                .h(t)
                .bg(bracket_color),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .right_0()
                .w(t)
                .h(arm)
                .bg(bracket_color),
        )
        // Bottom-left
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .w(arm)
                .h(t)
                .bg(bracket_color),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .w(t)
                .h(arm)
                .bg(bracket_color),
        )
        // Bottom-right
        .child(
            div()
                .absolute()
                .bottom_0()
                .right_0()
                .w(arm)
                .h(t)
                .bg(bracket_color),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .right_0()
                .w(t)
                .h(arm)
                .bg(bracket_color),
        )
}

/// Basic Filament Panel (`surf` fill, 1px `line` border, `radius-0`, optional crop-mark brackets).
pub fn fl_panel(theme: &FilamentTheme, brackets: bool, focused: bool) -> Div {
    let base = div().bg(theme.surf).border_1().border_color(theme.line);
    if brackets {
        let bracket_color = if focused { theme.sig } else { theme.line2 };
        with_crop_brackets(base, bracket_color)
    } else {
        base
    }
}

pub fn fl_kbd(key: impl Into<SharedString>, theme: &FilamentTheme) -> Div {
    div()
        .px(px(5.0))
        .py(px(2.0))
        .bg(theme.surf)
        .border_1()
        .border_color(theme.line2)
        .text_color(theme.mute)
        .text_size(px(12.0))
        .line_height(px(14.0))
        .child(key.into())
}

pub fn fl_chip(label: impl Into<SharedString>, live: bool, theme: &FilamentTheme) -> Div {
    let mut chip = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(24.0))
        .px(px(SPACE_8))
        .border_1()
        .border_color(theme.line)
        .text_color(theme.mute)
        .text_size(px(12.0))
        .whitespace_nowrap();

    if live {
        chip = chip.child(div().w(px(6.0)).h(px(6.0)).bg(theme.ink));
    }

    chip.child(label.into())
}

pub fn fl_status_square(kind: StatusKind, theme: &FilamentTheme) -> Div {
    match kind {
        StatusKind::Idle => div()
            .w(px(MARK))
            .h(px(MARK))
            .border_1()
            .border_color(theme.line2),
        StatusKind::Active => div().w(px(MARK)).h(px(MARK)).bg(theme.ink),
        StatusKind::Error => div().w(px(MARK)).h(px(MARK)).bg(theme.sig),
    }
}

/// A Braille spinner frame (Filament `Spinner`): one glyph in the Braille font, in `ink`
/// (running work is not attention), centred in a fixed `SPINNER_BOX_WIDTH` x `line_height`
/// box so it never nudges neighbouring text whichever fallback font draws it.
pub fn fl_spinner(frame: usize, line_height: f32, theme: &FilamentTheme) -> Div {
    let glyph = crate::braille::SPINNER_FRAMES[frame % crate::braille::SPINNER_FRAMES.len()];
    div()
        .flex_shrink_0()
        .w(px(SPINNER_BOX_WIDTH))
        .h(px(line_height))
        .flex()
        .items_center()
        .justify_center()
        .font_family(FONT_BRAILLE)
        .text_size(px(14.0))
        .line_height(px(line_height))
        .text_color(theme.ink)
        .child(glyph)
}

pub fn fl_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    kbd_hint: Option<&'static str>,
    variant: ButtonVariant,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    fl_button_with_leading(id, None, label, kbd_hint, variant, theme)
}

/// `fl_button` with an optional leading element (an icon or `fl_spinner`) drawn in its own
/// box before the label. Give the leading element `BUTTON_LINE_HEIGHT` as its height.
pub fn fl_button_with_leading(
    id: impl Into<gpui::ElementId>,
    leading: Option<AnyElement>,
    label: impl Into<SharedString>,
    kbd_hint: Option<&'static str>,
    variant: ButtonVariant,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    let (bg, fg, border, hover_bg, hover_border) = match variant {
        ButtonVariant::Secondary => (
            gpui::transparent_black(),
            theme.ink,
            theme.line2,
            theme.hover,
            theme.ink,
        ),
        ButtonVariant::Primary => (
            theme.ink,
            theme.bg,
            theme.ink,
            theme.ink.opacity(0.86),
            theme.ink,
        ),
        ButtonVariant::Signal => (
            theme.sig,
            theme.on_sig,
            theme.sig,
            theme.sig.opacity(0.88),
            theme.sig,
        ),
        ButtonVariant::Ghost => (
            gpui::transparent_black(),
            theme.mute,
            gpui::transparent_black(),
            theme.hover,
            theme.line,
        ),
    };

    let mut btn = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(SPACE_8))
        .h(px(32.0))
        .px(px(SPACE_12))
        .bg(bg)
        .text_color(fg)
        .border_1()
        .border_color(border)
        .text_size(px(13.0))
        .line_height(px(BUTTON_LINE_HEIGHT))
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).border_color(hover_border))
        .children(leading)
        .child(label.into());

    if let Some(hint) = kbd_hint {
        let hint_border = match variant {
            ButtonVariant::Signal => theme.on_sig.opacity(0.45),
            ButtonVariant::Primary => theme.bg.opacity(0.45),
            _ => theme.line2,
        };
        let hint_fg = match variant {
            ButtonVariant::Signal => theme.on_sig,
            ButtonVariant::Primary => theme.bg,
            _ => theme.mute,
        };
        btn = btn.child(
            div()
                .px(px(4.0))
                .py(px(1.0))
                .border_1()
                .border_color(hint_border)
                .text_color(hint_fg)
                .text_size(px(11.0))
                .line_height(px(13.0))
                .child(hint),
        );
    }

    btn
}

pub fn fl_notice(
    kind: NoticeKind,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    action: Option<AnyElement>,
    theme: &FilamentTheme,
) -> Div {
    let mark_color = match kind {
        NoticeKind::Info => theme.ink,
        NoticeKind::Error => theme.sig,
    };
    let border_color = match kind {
        NoticeKind::Info => theme.line2,
        NoticeKind::Error => theme.sig,
    };

    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(SPACE_12))
        .px(px(SPACE_16))
        .py(px(SPACE_12))
        .bg(theme.surf)
        .border_1()
        .border_color(border_color)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_12))
                .flex_1()
                .min_w_0()
                .child(div().w(px(MARK)).h(px(MARK)).bg(mark_color).flex_shrink_0())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_4))
                        .min_w_0()
                        .child(
                            div()
                                .text_color(theme.ink)
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .text_color(theme.mute)
                                .text_size(px(13.0))
                                .child(detail.into()),
                        ),
                ),
        );

    if let Some(el) = action {
        row = row.child(el);
    }

    row
}

pub fn fl_divider_h(theme: &FilamentTheme) -> Div {
    div().w_full().h(px(1.0)).bg(theme.line)
}

pub fn fl_divider_v(theme: &FilamentTheme) -> Div {
    div().h_full().w(px(1.0)).bg(theme.line)
}
