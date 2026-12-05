use crate::control::FlControl;
use crate::icons::{ICON_SIZE, Icon, fl_icon, paint_icon};
use crate::tokens::{
    BRACKET_LEN, FONT_SANS, FilamentTheme, MARK, SPACE_4, SPACE_8, SPACE_12, SPACE_16, TextStep,
    ThemePreference,
};
use gpui::{
    AnyElement, AnyView, App, Bounds, Context, Div, HitboxBehavior, Hsla, PathBuilder, Pixels,
    Render, SharedString, Stateful, Window, canvas, div, fill, point, prelude::*, px, size,
};

/// Line height of a button label. Leading elements (icons, the Braille spinner) use the
/// same box height so they centre on the label instead of shifting it.
pub const BUTTON_LINE_HEIGHT: f32 = 16.0;

/// Width of the box the Braille spinner's cell is painted in, so a label beside it
/// keeps its place.
pub const SPINNER_BOX_WIDTH: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Secondary,
    Primary,
    Signal,
    Danger,
    Ghost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Idle,
    Active,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    /// Needs the person, but nothing is broken.
    Warning,
    Error,
}

/// Adds Filament's 10px x 1px crop-mark corner brackets to a panel, inset just inside
/// its border. Resting brackets are `line2`; focused brackets are `sig`.
///
/// The arms are painted from one canvas's bounds rather than laid out as eight
/// `bottom: 0` / `right: 0` children. GPUI rounds a child's position relative to its
/// parent but its size against the running total, so in a panel with a fractional
/// height (wrapped text, a centred dialog) a 1px arm laid out at the bottom can land
/// on the border row, which GPUI paints over the children.
pub fn with_crop_brackets(panel: Div, bracket_color: Hsla) -> Div {
    panel.relative().child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let inset = px(5.0);
                let inner = Bounds::new(
                    point(bounds.origin.x + inset, bounds.origin.y + inset),
                    size(
                        (bounds.size.width - inset * 2.0).max(px(0.0)),
                        (bounds.size.height - inset * 2.0).max(px(0.0)),
                    ),
                );
                for arm in crop_bracket_arms(inner) {
                    window.paint_quad(fill(arm, bracket_color));
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

/// The eight arms of the corner brackets inside `b`.
fn crop_bracket_arms(b: Bounds<Pixels>) -> [Bounds<Pixels>; 8] {
    let arm = px(BRACKET_LEN).min(b.size.width).min(b.size.height);
    let t = px(1.0);
    let (l, r, top, bot) = (b.left(), b.right(), b.top(), b.bottom());
    let rect = |x, y, w, h| Bounds::new(point(x, y), size(w, h));
    [
        rect(l, top, arm, t),
        rect(l, top, t, arm),
        rect(r - arm, top, arm, t),
        rect(r - t, top, t, arm),
        rect(l, bot - t, arm, t),
        rect(l, bot - arm, t, arm),
        rect(r - arm, bot - t, arm, t),
        rect(r - t, bot - arm, t, arm),
    ]
}

/// Basic Filament Panel (`surf` fill, 1px `line` border, square corners, optional crop-mark brackets).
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
        .border_color(theme.line)
        .text_color(theme.mute)
        .text_size(theme.text(TextStep::Value))
        .line_height(theme.sz(14.0))
        .child(key.into())
}

pub fn fl_chip(label: impl Into<SharedString>, live: bool, theme: &FilamentTheme) -> Div {
    let mut chip = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(theme.sp(24.0))
        .px(px(SPACE_8))
        .bg(theme.surf2)
        .text_color(theme.mute)
        .text_size(theme.text(TextStep::Value))
        .whitespace_nowrap();

    if live {
        chip = chip.child(div().flex_shrink_0().w(px(6.0)).h(px(6.0)).bg(theme.ink));
    }

    chip.child(label.into())
}

pub fn fl_status_square(kind: StatusKind, theme: &FilamentTheme) -> Div {
    // A mark keeps its size when the text beside it runs out of room.
    let mark = div().flex_shrink_0();
    match kind {
        StatusKind::Idle => mark
            .w(px(MARK))
            .h(px(MARK))
            .border_1()
            .border_color(theme.line2),
        StatusKind::Active => mark.w(px(MARK)).h(px(MARK)).bg(theme.ink),
        StatusKind::Warning => mark.w(px(MARK)).h(px(MARK)).bg(theme.warn),
        StatusKind::Error => mark.w(px(MARK)).h(px(MARK)).bg(theme.danger),
    }
}

/// A Braille spinner frame (Filament `Spinner`): one Braille cell painted with the
/// field's dots, never a font glyph, in `ink` (running work is not attention), centred
/// in a fixed `SPINNER_BOX_WIDTH` x `line_height` box. `frame` advances one step per
/// tick; [`crate::SPINNER_FRAME_COUNT`] steps make one seamless turn.
pub fn fl_spinner(frame: usize, line_height: f32, theme: &FilamentTheme) -> Div {
    let color = theme.ink;
    div()
        .flex_shrink_0()
        .w(px(SPINNER_BOX_WIDTH))
        .h(px(line_height))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    // Under reduced motion it holds its first frame; the label
                    // beside it still says what is running.
                    let frame = if crate::motion::reduced_motion(cx) {
                        0
                    } else {
                        frame
                    };
                    crate::braille::paint_spinner(bounds, frame, color, window)
                },
            )
            .size_full(),
        )
}

/// (fill, text, border, hover fill, hover border) for a button variant. A secondary
/// button's edge is `line2`, which keeps 3:1 against the ground, and turns `ink` on
/// hover.
fn button_variant_colors(
    variant: ButtonVariant,
    theme: &FilamentTheme,
) -> (Hsla, Hsla, Hsla, Hsla, Hsla) {
    match variant {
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
        ButtonVariant::Danger => (
            theme.danger_fill,
            theme.on_danger,
            theme.danger_fill,
            theme.danger_fill.opacity(0.88),
            theme.danger_fill,
        ),
        ButtonVariant::Ghost => (
            gpui::transparent_black(),
            theme.mute,
            gpui::transparent_black(),
            theme.hover,
            gpui::transparent_black(),
        ),
    }
}

/// Fill of a button of `variant` while it is pressed: a step past its hover fill.
fn button_pressed_bg(variant: ButtonVariant, theme: &FilamentTheme) -> Hsla {
    match variant {
        ButtonVariant::Secondary | ButtonVariant::Ghost => theme.pressed,
        ButtonVariant::Primary => theme.ink.opacity(0.74),
        ButtonVariant::Signal => theme.sig.opacity(0.78),
        ButtonVariant::Danger => theme.danger_fill.opacity(0.78),
    }
}

/// A pressed fill for a custom hover fill: the same colour, a step stronger.
fn pressed_from_hover(hover: Hsla) -> Hsla {
    Hsla {
        a: (hover.a * 1.8).min(1.0),
        ..hover
    }
}

/// Widest a tooltip's text runs before it wraps.
const TOOLTIP_MAX_W: f32 = 420.0;

struct FlTooltip {
    label: SharedString,
    kbd: Option<SharedString>,
    theme: FilamentTheme,
}

impl Render for FlTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut tip = div()
            .font_family(FONT_SANS)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_8))
            .px(px(SPACE_8))
            .py(px(SPACE_4))
            .bg(self.theme.surf)
            .border_1()
            // An overlay: no shadow, a `line2` edge sets it off what it covers.
            .border_color(self.theme.line2)
            .text_color(self.theme.ink)
            .text_size(self.theme.text(TextStep::Value))
            .line_height(self.theme.sz(17.0))
            // Short labels stay on one line; a long message wraps instead of
            // running off the window.
            .child(div().max_w(px(TOOLTIP_MAX_W)).child(self.label.clone()));

        if let Some(kbd) = self.kbd.clone() {
            tip = tip.child(fl_kbd(kbd, &self.theme));
        }

        tip
    }
}

/// Builds a Filament-themed tooltip view showing an action label and optional keyboard shortcut.
pub fn fl_tooltip(
    label: impl Into<SharedString>,
    kbd: Option<SharedString>,
    theme: &FilamentTheme,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    let theme = *theme;
    move |_window: &mut Window, cx: &mut App| {
        let label = label.clone();
        let kbd = kbd.clone();
        cx.new(move |_| FlTooltip { label, kbd, theme }).into()
    }
}

pub fn fl_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    kbd_hint: Option<SharedString>,
    variant: ButtonVariant,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    fl_button_with_leading(id, None, label, kbd_hint, variant, theme)
}

/// `fl_button` with a custom Filament vector icon leading the label.
pub fn fl_button_with_icon(
    id: impl Into<gpui::ElementId>,
    icon: Icon,
    label: impl Into<SharedString>,
    kbd_hint: Option<SharedString>,
    variant: ButtonVariant,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    let (_, fg, _, _, _) = button_variant_colors(variant, theme);
    fl_button_with_leading(
        id,
        Some(fl_icon(icon, theme.sf(ICON_SIZE), fg)),
        label,
        kbd_hint,
        variant,
        theme,
    )
}

/// Compact square icon-only button with a Filament tooltip showing the action label and shortcut.
pub fn fl_icon_button(
    id: impl Into<gpui::ElementId>,
    icon: Icon,
    tooltip_label: impl Into<SharedString>,
    tooltip_kbd: Option<SharedString>,
    variant: ButtonVariant,
    icon_color: Option<Hsla>,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    fl_icon_button_untipped(id, icon, variant, icon_color, theme).tooltip(fl_tooltip(
        tooltip_label,
        tooltip_kbd,
        theme,
    ))
}

/// `fl_icon_button` without its tooltip, for a caller that attaches one itself (and
/// can leave it off, e.g. while the button's context menu is open over it).
pub fn fl_icon_button_untipped(
    id: impl Into<gpui::ElementId>,
    icon: Icon,
    variant: ButtonVariant,
    icon_color: Option<Hsla>,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    let (_, fg, _, _, _) = button_variant_colors(variant, theme);
    let color = icon_color.unwrap_or(fg);
    fl_square_button(
        id,
        fl_icon(icon, theme.sf(ICON_SIZE), color),
        variant,
        theme,
    )
    .text_color(color)
}

/// Square icon-only button whose icon and hover fill change color on pointer hover
/// (e.g. neutral Delete at rest that turns red on hover), with a tooltip.
#[allow(clippy::too_many_arguments)]
pub fn fl_icon_button_hover(
    id: impl Into<gpui::ElementId>,
    icon: Icon,
    tooltip_label: impl Into<SharedString>,
    tooltip_kbd: Option<SharedString>,
    variant: ButtonVariant,
    rest_color: Option<Hsla>,
    hover_color: Hsla,
    hover_bg: Option<Hsla>,
    hover_border: Option<Hsla>,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    fl_icon_button_untipped_hover(
        id,
        icon,
        variant,
        rest_color,
        hover_color,
        hover_bg,
        hover_border,
        theme,
    )
    .tooltip(fl_tooltip(tooltip_label, tooltip_kbd, theme))
}

/// `fl_icon_button_hover` without a tooltip (for mobile/custom callers).
#[allow(clippy::too_many_arguments)]
pub fn fl_icon_button_untipped_hover(
    id: impl Into<gpui::ElementId>,
    icon: Icon,
    variant: ButtonVariant,
    rest_color: Option<Hsla>,
    hover_color: Hsla,
    hover_bg: Option<Hsla>,
    hover_border: Option<Hsla>,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    let (bg, fg, border, default_hover_bg, default_hover_border) =
        button_variant_colors(variant, theme);
    let rest = rest_color.unwrap_or(fg);
    let h_bg = hover_bg.unwrap_or(default_hover_bg);
    let h_border = hover_border.unwrap_or(default_hover_border);
    let pressed_bg = match hover_bg {
        Some(custom) => pressed_from_hover(custom),
        None => button_pressed_bg(variant, theme),
    };
    let icon_sz = theme.sf(ICON_SIZE);

    div()
        .id(id)
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(theme.target(32.0))
        .h(theme.target(32.0))
        .bg(bg)
        .text_color(rest)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .hover(move |s| s.bg(h_bg).border_color(h_border))
        .active(move |s| s.bg(pressed_bg))
        .fl_focusable(theme)
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |bounds, hitbox, window, _| {
                    let color = if hitbox.is_hovered(window) {
                        hover_color
                    } else {
                        rest
                    };
                    let icon_bounds = Bounds::new(
                        point(
                            bounds.origin.x + (bounds.size.width - px(icon_sz)) * 0.5,
                            bounds.origin.y + (bounds.size.height - px(icon_sz)) * 0.5,
                        ),
                        size(px(icon_sz), px(icon_sz)),
                    );
                    paint_icon(icon, icon_bounds, color, window);
                },
            )
            .size_full(),
        )
}

/// 32px square button (a touch target in a touch layout) around any glyph (an
/// icon, or a spinner while busy), without a tooltip. Like every button helper's,
/// it is a Tab stop with a keyboard focus ring ([`FlControl`]); chain
/// [`FlControl::fl_disabled`] to disable it.
pub fn fl_square_button(
    id: impl Into<gpui::ElementId>,
    glyph: impl IntoElement,
    variant: ButtonVariant,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    let (bg, fg, border, hover_bg, hover_border) = button_variant_colors(variant, theme);
    let pressed_bg = button_pressed_bg(variant, theme);
    div()
        .id(id)
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(theme.target(32.0))
        .h(theme.target(32.0))
        .bg(bg)
        .text_color(fg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).border_color(hover_border))
        .active(move |s| s.bg(pressed_bg))
        .fl_focusable(theme)
        .child(glyph)
}

/// `fl_button` with an optional leading element (an icon or `fl_spinner`) drawn in its own
/// box before the label. Give the leading element `BUTTON_LINE_HEIGHT` as its height.
///
/// Every button helper returns a keyboard-reachable control: a Tab stop that Enter or
/// Space presses, with the `sig` focus ring outside its edge while it has keyboard
/// focus ([`FlControl::fl_focusable`]). Chain [`FlControl::fl_disabled`] for the
/// disabled state.
pub fn fl_button_with_leading(
    id: impl Into<gpui::ElementId>,
    leading: Option<AnyElement>,
    label: impl Into<SharedString>,
    kbd_hint: Option<SharedString>,
    variant: ButtonVariant,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    let (bg, fg, border, hover_bg, hover_border) = button_variant_colors(variant, theme);
    let pressed_bg = button_pressed_bg(variant, theme);

    let mut btn = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(SPACE_8))
        .h(theme.target(32.0))
        .px(px(SPACE_12))
        .bg(bg)
        .text_color(fg)
        .border_1()
        .border_color(border)
        .text_size(theme.sz(13.0))
        .line_height(theme.sz(BUTTON_LINE_HEIGHT))
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).border_color(hover_border))
        .active(move |s| s.bg(pressed_bg))
        .fl_focusable(theme)
        .children(leading)
        .child(label.into());

    if let Some(hint) = kbd_hint {
        let hint_border = match variant {
            ButtonVariant::Signal => theme.on_sig.opacity(0.45),
            ButtonVariant::Danger => theme.on_danger.opacity(0.45),
            ButtonVariant::Primary => theme.bg.opacity(0.45),
            _ => theme.line,
        };
        let hint_fg = match variant {
            ButtonVariant::Signal => theme.on_sig,
            ButtonVariant::Danger => theme.on_danger,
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
                .text_size(theme.text(TextStep::Value))
                .line_height(theme.sz(15.0))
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
    notice(
        kind,
        title.into(),
        detail.into(),
        action,
        None,
        false,
        theme,
    )
}

/// `fl_notice` with its action under the text, for a space too narrow to put
/// them side by side.
pub fn fl_notice_stacked(
    kind: NoticeKind,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    action: AnyElement,
    theme: &FilamentTheme,
) -> Div {
    notice(
        kind,
        title.into(),
        detail.into(),
        Some(action),
        None,
        true,
        theme,
    )
}

/// `fl_notice` (`stacked`: `fl_notice_stacked`) with a dismiss button that stays
/// at the end of the title's row however narrow the notice gets, instead of
/// wrapping with the actions. An empty `detail` leaves the notice one line tall.
pub fn fl_notice_dismissible(
    kind: NoticeKind,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    action: Option<AnyElement>,
    dismiss: AnyElement,
    stacked: bool,
    theme: &FilamentTheme,
) -> Div {
    notice(
        kind,
        title.into(),
        detail.into(),
        action,
        Some(dismiss),
        stacked,
        theme,
    )
}

fn notice(
    kind: NoticeKind,
    title: SharedString,
    detail: SharedString,
    action: Option<AnyElement>,
    dismiss: Option<AnyElement>,
    stacked: bool,
    theme: &FilamentTheme,
) -> Div {
    let mark_color = match kind {
        NoticeKind::Info => theme.ink,
        NoticeKind::Warning => theme.warn,
        NoticeKind::Error => theme.danger,
    };
    let border_color = match kind {
        NoticeKind::Info => theme.line,
        NoticeKind::Warning => theme.warn.opacity(0.6),
        NoticeKind::Error => theme.danger.opacity(0.6),
    };

    let frame = div()
        .flex()
        .gap(px(SPACE_12))
        .px(px(SPACE_16))
        .py(px(SPACE_12))
        .bg(theme.surf)
        .border_1()
        .border_color(border_color);
    let mut row = if stacked {
        frame.flex_col().items_start()
    } else {
        frame.flex_row().items_center().justify_between()
    };
    let text = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_12))
        .min_w_0();
    let text = if stacked {
        text.w_full()
    } else {
        text.flex_1()
    }
    .child(div().w(px(MARK)).h(px(MARK)).bg(mark_color).flex_shrink_0())
    .child(
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(SPACE_4))
            .min_w_0()
            .child(
                div()
                    .text_color(theme.ink)
                    .text_size(theme.sz(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(title),
            )
            .when(!detail.is_empty(), |col| {
                col.child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(13.0))
                        .child(detail),
                )
            }),
    );
    row = match (stacked, dismiss) {
        // Stacked, the dismiss button shares the title's row, tucked into the
        // corner padding, and the text wraps before it.
        (true, Some(dismiss)) => row.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(SPACE_4))
                .child(text.flex_1())
                .child(
                    div()
                        .flex_shrink_0()
                        .mt(px(-SPACE_8))
                        .mr(px(-SPACE_8))
                        .child(dismiss),
                ),
        ),
        (false, Some(dismiss)) => {
            let row = row.child(text);
            let row = match action {
                Some(el) => row.child(el),
                None => row,
            };
            return row.child(div().flex_shrink_0().child(dismiss));
        }
        (_, None) => row.child(text),
    };

    if let Some(el) = action {
        row = row.child(el);
    }

    row
}

/// A row of a settings page: its title and a line about it on the left, its control
/// on the right.
pub fn fl_setting_row(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    control: impl IntoElement,
    theme: &FilamentTheme,
) -> Div {
    div()
        .py(px(11.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_color(theme.ink)
                        .text_size(theme.sz(14.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(12.0))
                        .child(detail.into()),
                ),
        )
        .child(div().flex_shrink_0().child(control))
}

/// The theme choice every app's settings offer: System (the desktop's light or dark
/// style), Light and Dark, with the current one pressed. `on_pick` gets the one
/// chosen.
pub fn fl_theme_choice(
    current: ThemePreference,
    theme: &FilamentTheme,
    on_pick: impl Fn(ThemePreference, &mut Window, &mut App) + 'static,
) -> Div {
    let on_pick = std::rc::Rc::new(on_pick);
    let mut row = div().flex().flex_row().flex_wrap().gap(px(6.0));
    for pref in ThemePreference::ALL {
        let variant = if pref == current {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        };
        let id = SharedString::from(format!("theme-choice-{}", pref.as_config_str()));
        let button = match pref {
            ThemePreference::System => fl_button(id, pref.label(), None, variant, theme),
            ThemePreference::Light => {
                fl_button_with_icon(id, Icon::Sun, pref.label(), None, variant, theme)
            }
            ThemePreference::Dark => {
                fl_button_with_icon(id, Icon::Moon, pref.label(), None, variant, theme)
            }
        };
        let on_pick = on_pick.clone();
        row = row.child(
            button
                .h(theme.target(32.0))
                .on_click(move |_, window, cx| on_pick(pref, window, cx)),
        );
    }
    row
}

pub fn fl_divider_h(theme: &FilamentTheme) -> Div {
    div().w_full().h(px(1.0)).bg(theme.line)
}

pub fn fl_divider_v(theme: &FilamentTheme) -> Div {
    div().h_full().w(px(1.0)).bg(theme.line)
}

/// The glyph on a client-side title bar's maximize button: one square while the
/// window is restored, and two overlapping squares (restore) while it is maximized.
pub fn fl_window_maximize_glyph(is_maximized: bool, color: Hsla) -> AnyElement {
    if !is_maximized {
        return div()
            .w(px(9.0))
            .h(px(9.0))
            .border_1()
            .border_color(color)
            .into_any_element();
    }
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let x0 = bounds.origin.x + px(1.0);
            let y0 = bounds.origin.y + px(1.0);
            let mut front = PathBuilder::stroke(px(1.0));
            front.move_to(point(x0, y0 + px(2.5)));
            front.line_to(point(x0 + px(7.0), y0 + px(2.5)));
            front.line_to(point(x0 + px(7.0), y0 + px(9.5)));
            front.line_to(point(x0, y0 + px(9.5)));
            front.close();
            if let Ok(p) = front.build() {
                window.paint_path(p, color);
            }

            let mut back = PathBuilder::stroke(px(1.0));
            back.move_to(point(x0 + px(2.5), y0 + px(2.5)));
            back.line_to(point(x0 + px(2.5), y0));
            back.line_to(point(x0 + px(9.5), y0));
            back.line_to(point(x0 + px(9.5), y0 + px(7.0)));
            back.line_to(point(x0 + px(7.0), y0 + px(7.0)));
            if let Ok(p) = back.build() {
                window.paint_path(p, color);
            }
        },
    )
    .w(px(12.0))
    .h(px(12.0))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_bracket_arms_hug_every_corner_inside_the_box() {
        let b = Bounds::new(point(px(10.0), px(20.0)), size(px(300.0), px(200.0)));
        let arms = crop_bracket_arms(b);
        for arm in arms {
            assert!(
                arm.left() >= b.left() && arm.right() <= b.right(),
                "{arm:?}"
            );
            assert!(
                arm.top() >= b.top() && arm.bottom() <= b.bottom(),
                "{arm:?}"
            );
        }
        // The bottom horizontal arms sit on the last row of the box, flush with the
        // ends of the vertical arms, not one row lower on the panel border.
        assert_eq!(arms[4].bottom(), b.bottom());
        assert_eq!(arms[5].bottom(), b.bottom());
        assert_eq!(arms[6].bottom(), b.bottom());
        assert_eq!(arms[7].bottom(), b.bottom());
        assert_eq!(arms[6].right(), b.right());
    }
}
