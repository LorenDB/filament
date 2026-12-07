//! Drawing the window: the title bar, the panel of settings on the left,
//! the preview filling the rest, and the status bar.

use crate::app::{Drag, THUMB_H, THUMB_W, WallpapersApp, fit_rect, pane_device};
use crate::controls::{self, Control, Section};
use crate::preview::{self, Job, Target, View};
use filament_ui::{
    ButtonVariant, FONT_MONO, FONT_SANS, FieldState, FilamentTheme, FlField, FlFocusRoot, Icon,
    SYSTEM_MOVES_WINDOW, fl_button, fl_draws_title_bar, fl_icon_button, fl_kbd, fl_tooltip,
    fl_window_controls, fl_window_resize_frame, fl_yscroll_overlay,
};
use gpui::{
    AnyElement, BorderStyle, Bounds, ContentMask, Context, CursorStyle, Decorations, Div,
    ElementId, FontWeight, Hsla, MouseButton, Pixels, Render, RenderImage, SharedString, Stateful,
    Window, WindowControlArea, canvas, div, fill, img, linear_color_stop, linear_gradient, point,
    prelude::*, px, quad, size, transparent_black,
};
use std::sync::Arc;
use wallpaper_core::field::{Geometry, SHEET};
use wallpaper_core::{Background, Fade, Foreground, Hsl, Palette, Rgb};

const PANEL_WIDTH: f32 = 340.0;
/// Horizontal padding inside the panel's rows.
const ROW_PAD_L: f32 = 14.0;
const ROW_PAD_R: f32 = 16.0;
const LABEL_WIDTH: f32 = 72.0;
const VALUE_WIDTH: f32 = 56.0;
const SWATCH_COLUMNS: usize = 6;
/// How far the colour mixer's rows sit in from the panel's other rows.
const MIX_INDENT: f32 = 10.0;

pub fn hsla(c: Rgb) -> Hsla {
    let [r, g, b] = c.0;
    gpui::rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32).into()
}

fn id(name: &'static str, i: usize) -> ElementId {
    ElementId::named_usize(name, i)
}

fn role_name(role: Control) -> &'static str {
    match role {
        Control::Ground => "ground",
        Control::Ink => "ink",
        _ => "accent",
    }
}

/// A colour slider's track: the colours along it, evenly spaced, the
/// colour mixed so far, and the track's edge.
struct ColourTrack {
    stops: Vec<Hsla>,
    color: Hsla,
    edge: Hsla,
}

/// The colours along a mixer slider's track. Hue shows every hue at its
/// fullest, so one can be found whatever the colour; saturation and
/// lightness show what moving them would make. Between stops the colour
/// changes evenly in sRGB, as HSL's does.
fn mix_stops(control: Control, hsl: Hsl) -> Vec<Rgb> {
    let at = |h: f32, s: f32, l: f32| Rgb::from_hsl(Hsl { h, s, l });
    match control {
        Control::MixHue => (0..=6).map(|i| at(i as f32 * 60.0, 1.0, 0.5)).collect(),
        Control::MixSat => vec![at(hsl.h, 0.0, hsl.l), at(hsl.h, 1.0, hsl.l)],
        _ => vec![
            at(hsl.h, hsl.s, 0.0),
            at(hsl.h, hsl.s, 0.5),
            at(hsl.h, hsl.s, 1.0),
        ],
    }
}

fn paint_colour_track(
    bounds: Bounds<Pixels>,
    track: &ColourTrack,
    t: f32,
    knob: Hsla,
    window: &mut Window,
) {
    // Stops on whole device pixels, so neighbouring gradients meet without
    // a seam.
    let sf = window.scale_factor();
    let x = |f: f32| {
        let x = bounds.left() + bounds.size.width * f;
        px((f32::from(x) * sf).round() / sf)
    };
    let mid = bounds.center().y;
    let (top, bottom) = (mid - px(5.0), mid + px(5.0));
    let n = track.stops.len().saturating_sub(1).max(1) as f32;
    for (i, pair) in track.stops.windows(2).enumerate() {
        window.paint_quad(fill(
            Bounds::from_corners(
                point(x(i as f32 / n), top),
                point(x((i + 1) as f32 / n), bottom),
            ),
            linear_gradient(
                90.0,
                linear_color_stop(pair[0], 0.0),
                linear_color_stop(pair[1], 1.0),
            ),
        ));
    }
    window.paint_quad(quad(
        Bounds::from_corners(point(x(0.0), top), point(x(1.0), bottom)),
        px(0.0),
        transparent_black(),
        px(1.0),
        track.edge,
        BorderStyle::Solid,
    ));
    let at = bounds.left() + bounds.size.width * t;
    window.paint_quad(quad(
        Bounds::from_corners(
            point(at - px(4.0), top - px(4.0)),
            point(at + px(4.0), bottom + px(4.0)),
        ),
        px(0.0),
        track.color,
        px(2.0),
        knob,
        BorderStyle::Solid,
    ));
}

/// An option among several: outlined, with the chosen one in the accent.
fn chip(
    id: ElementId,
    label: impl Into<SharedString>,
    chosen: bool,
    theme: &FilamentTheme,
) -> Stateful<Div> {
    let (border, hover) = if chosen {
        (theme.sig, theme.sig)
    } else {
        (theme.line, theme.line2)
    };
    let ink = theme.ink;
    div()
        .id(id)
        .h(theme.sp(24.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .border_1()
        .border_color(border)
        .when(chosen, |d| d.bg(theme.bg))
        .text_size(theme.sz(12.0))
        .text_color(if chosen { theme.ink } else { theme.mute })
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.border_color(hover).text_color(ink))
        .child(label.into())
}

fn chips() -> Div {
    div().flex().flex_row().flex_wrap().gap(px(4.0))
}

fn section_header(section: Section, theme: &FilamentTheme) -> Div {
    div()
        .px(px(ROW_PAD_L + 2.0))
        .pt(px(18.0))
        .pb(px(6.0))
        .text_size(theme.sz(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.mute)
        .child(section.title())
}

/// A row's label and, on the right, its value.
fn row_heading(label: &'static str, value: impl Into<SharedString>, theme: &FilamentTheme) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .text_size(theme.sz(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink)
                .child(label),
        )
        .child(row_value(value, theme))
}

fn row_value(value: impl Into<SharedString>, theme: &FilamentTheme) -> Div {
    div()
        .min_w_0()
        .truncate()
        .font_family(FONT_MONO)
        .text_size(theme.sz(11.5))
        .text_color(theme.mute)
        .child(value.into())
}

fn degrees(turn: u16) -> String {
    format!("{turn}°")
}

fn fade_label(fade: Fade) -> &'static str {
    fade.label()
}

/// What the preview pane needs to paint, copied out of the app.
struct PreviewPaint {
    image: Option<(Arc<RenderImage>, Job)>,
    view: View,
    size: (u32, u32),
    centre: (f32, f32),
    ground: Hsla,
    frame: Hsla,
    marks: Hsla,
}

fn paint_preview(bounds: Bounds<Pixels>, p: &PreviewPaint, window: &mut Window) {
    let sf = window.scale_factor();
    window.with_content_mask(Some(ContentMask { bounds }), |window| match p.view {
        View::Fit => {
            let (rect, _, _) = fit_rect(bounds, sf, p.size);
            let one = px(1.0 / sf).max(px(1.0));
            // A frame just outside the picture, and crop marks off its corners.
            let outer = Bounds::from_corners(
                point(rect.left() - one, rect.top() - one),
                point(rect.right() + one, rect.bottom() + one),
            );
            window.paint_quad(fill(outer, p.frame));
            window.paint_quad(fill(rect, p.ground));
            let (gap, arm) = (px(8.0), px(14.0));
            let (l, r, t, b) = (
                rect.left() - gap,
                rect.right() + gap,
                rect.top() - gap,
                rect.bottom() + gap,
            );
            for (x, y, dx, dy) in [
                (l, t, 1.0, 1.0),
                (r, t, -1.0, 1.0),
                (l, b, 1.0, -1.0),
                (r, b, -1.0, -1.0),
            ] {
                let h = Bounds::from_corners(
                    point(x.min(x + arm * dx), y.min(y + one * dy)),
                    point(x.max(x + arm * dx), y.max(y + one * dy)),
                );
                let v = Bounds::from_corners(
                    point(x.min(x + one * dx), y.min(y + arm * dy)),
                    point(x.max(x + one * dx), y.max(y + arm * dy)),
                );
                window.paint_quad(fill(h, p.marks));
                window.paint_quad(fill(v, p.marks));
            }
            if let Some((image, job)) = &p.image
                && matches!(job.target, Target::Fit { .. })
            {
                let _ = window.paint_image(rect, Default::default(), image.clone(), 0, false);
            }
        }
        View::Actual => {
            let (pw, ph) = pane_device(bounds, sf);
            let (w, h) = p.size;
            let want = preview::actual_region(w, h, pw, ph, p.centre);
            let ox = (f32::from(bounds.origin.x) * sf).round() + ((pw - want.w) / 2) as f32;
            let oy = (f32::from(bounds.origin.y) * sf).round() + ((ph - want.h) / 2) as f32;
            let at = |x: f32, y: f32, w: u32, h: u32| {
                Bounds::new(
                    point(px(x / sf), px(y / sf)),
                    size(px(w as f32 / sf), px(h as f32 / sf)),
                )
            };
            window.paint_quad(fill(at(ox, oy, want.w, want.h), p.ground));
            if let Some((image, job)) = &p.image
                && let Target::Actual(r) = job.target
                && job.size == p.size
            {
                // A render for an older view position, shifted to where it
                // belongs until the new one arrives.
                let x = ox + r.x as f32 - want.x as f32;
                let y = oy + r.y as f32 - want.y as f32;
                let _ = window.paint_image(
                    at(x, y, r.w, r.h),
                    Default::default(),
                    image.clone(),
                    0,
                    false,
                );
            }
        }
    });
}

impl WallpapersApp {
    fn render_title_bar(
        &self,
        theme: &FilamentTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let is_csd = fl_draws_title_bar(window);
        let palette = if self.recipe.palette.name.is_empty() {
            "own palette".to_string()
        } else {
            self.recipe.palette.name.clone()
        };
        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .when(!is_csd, |d| d.pr(px(10.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                fl_button(
                    "btn-shuffle",
                    "Shuffle",
                    Some("R".into()),
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.shuffle(cx))),
            )
            .child(
                fl_button(
                    "btn-vary",
                    "Vary",
                    Some("V".into()),
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.vary(cx))),
            )
            .child(
                fl_button(
                    "btn-set",
                    "Set as wallpaper",
                    Some("Ctrl+B".into()),
                    ButtonVariant::Signal,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_wallpaper(cx))),
            )
            .child(
                fl_icon_button(
                    "btn-settings",
                    Icon::Settings,
                    "Settings",
                    Some("Ctrl+,".into()),
                    if self.settings_open {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    },
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
            .when(is_csd, |d| {
                d.child(fl_window_controls(
                    theme,
                    window.is_maximized(),
                    cx.listener(|this, _, window, _| this.close(window)),
                ))
            });

        div()
            .id("top-bar")
            .w_full()
            .h(theme.sp(44.0))
            .flex_shrink_0()
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .when(is_csd, |d| {
                // Touch drags on a window-drag area move the window.
                d.window_control_area(WindowControlArea::Drag)
                    .when(!SYSTEM_MOVES_WINDOW, |d| {
                        d.on_mouse_down(MouseButton::Left, |event, window, _| {
                            if event.click_count == 2 {
                                window.zoom_window();
                            } else {
                                window.start_window_move();
                            }
                        })
                    })
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .pl(px(16.0))
                    .child(div().flex_shrink_0().w(px(8.0)).h(px(8.0)).bg(theme.sig))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(theme.sz(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink)
                            .child("Filament Wallpapers"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(theme.sz(12.0))
                            .text_color(theme.mute)
                            .truncate()
                            .child(format!("{} · {palette}", self.recipe.name)),
                    ),
            )
            .child(right)
    }

    fn render_slider(
        &self,
        control: Control,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(spec) = control.slider() else {
            return div();
        };
        let value = self.slider_value(control);
        let (lo, hi) = (*spec.range.start(), *spec.range.end());
        let span = (hi - lo).max(f32::EPSILON);
        let t = ((value - lo) / span).clamp(0.0, 1.0);
        let zero = if lo < 0.0 && hi > 0.0 {
            -lo / span
        } else {
            0.0
        };
        let focused = control == self.focused;
        let dragging = matches!(self.drag, Some(Drag::Slider(c)) if c == control);
        let (rail, ink) = (theme.line, theme.ink);
        let knob = if focused || dragging {
            theme.sig
        } else {
            theme.ink
        };
        let colour_track = self
            .mixer
            .as_ref()
            .filter(|_| control.is_mix())
            .map(|m| ColourTrack {
                stops: mix_stops(control, m.hsl).into_iter().map(hsla).collect(),
                color: hsla(m.color()),
                edge: theme.line2,
            });
        let tracks = self.tracks.clone();
        let track = canvas(
            move |bounds, _, _| {
                tracks.borrow_mut().insert(control, bounds);
            },
            move |bounds, _, window, _| {
                if let Some(colour_track) = &colour_track {
                    paint_colour_track(bounds, colour_track, t, knob, window);
                    return;
                }
                let mid = bounds.center().y;
                let x = |f: f32| bounds.left() + bounds.size.width * f;
                window.paint_quad(fill(
                    Bounds::from_corners(
                        point(bounds.left(), mid - px(1.0)),
                        point(bounds.right(), mid + px(1.0)),
                    ),
                    rail,
                ));
                window.paint_quad(fill(
                    Bounds::from_corners(
                        point(x(zero.min(t)), mid - px(1.0)),
                        point(x(zero.max(t)), mid + px(1.0)),
                    ),
                    ink,
                ));
                window.paint_quad(fill(
                    Bounds::new(
                        point(x(t) - px(5.0), mid - px(5.0)),
                        size(px(10.0), px(10.0)),
                    ),
                    knob,
                ));
            },
        )
        .size_full();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .w(px(if control.is_mix() {
                        LABEL_WIDTH - MIX_INDENT
                    } else {
                        LABEL_WIDTH
                    }))
                    .flex_shrink_0()
                    .text_size(theme.sz(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.ink)
                    .whitespace_nowrap()
                    .child(control.label()),
            )
            .child(
                div()
                    .id(id("track", control as usize))
                    .flex_1()
                    .min_w_0()
                    .h(px(30.0))
                    .px(px(6.0))
                    .cursor(CursorStyle::PointingHand)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event, _, cx| {
                            this.on_track_down(control, event, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(track),
            )
            .child(
                div()
                    .w(px(VALUE_WIDTH))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .font_family(FONT_MONO)
                    .text_size(theme.sz(11.5))
                    .text_color(theme.mute)
                    .child((spec.format)(value)),
            )
    }

    fn render_presets(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let current = self.matching_preset();
        let ground = hsla(self.recipe.palette.ground);
        let mut grid = div().flex().flex_row().flex_wrap().gap(px(4.0)).pt(px(2.0));
        for (i, preset) in self.presets.iter().enumerate() {
            let chosen = current == Some(i);
            let line2 = theme.line2;
            let picture = div()
                .w(px(THUMB_W + 2.0))
                .h(px(THUMB_H + 2.0))
                .border_1()
                .border_color(if chosen { theme.sig } else { theme.line })
                .bg(ground)
                .when_some(self.thumbs.get(i).cloned(), |d, image| {
                    d.child(img(image).w(px(THUMB_W)).h(px(THUMB_H)))
                });
            grid = grid.child(
                div()
                    .id(id("preset", i))
                    .w(px(THUMB_W + 2.0))
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .pb(px(4.0))
                    .cursor_pointer()
                    .group("preset")
                    .hover(move |s| s.border_color(line2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focused = Control::Preset;
                        this.load_preset(i, cx);
                    }))
                    .child(picture)
                    .child(
                        div()
                            .text_size(theme.sz(11.0))
                            .text_color(if chosen { theme.ink } else { theme.mute })
                            .truncate()
                            .child(preset.name.clone()),
                    ),
            );
        }
        grid
    }

    fn render_palettes(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let mut grid = div().flex().flex_row().flex_wrap().gap(px(4.0)).pt(px(6.0));
        let inner = PANEL_WIDTH - ROW_PAD_L - ROW_PAD_R - 2.0;
        let w = ((inner - 4.0 * (SWATCH_COLUMNS - 1) as f32) / SWATCH_COLUMNS as f32).floor();
        for (i, p) in Palette::stock().into_iter().enumerate() {
            let chosen = p == self.recipe.palette;
            let name = p.name.clone();
            let (ground, ink, accent) = (hsla(p.ground), hsla(p.ink), hsla(p.accent));
            let line2 = theme.line2;
            grid = grid.child(
                div()
                    .id(id("palette", i))
                    .w(px(w))
                    .h(px(30.0))
                    .border_1()
                    .border_color(if chosen { theme.sig } else { theme.line })
                    .when(chosen, |d| d.border_2())
                    .bg(ground)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .hover(move |s| s.border_color(line2))
                    .tooltip(fl_tooltip(name, None, theme))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focused = Control::Palette;
                        let p = p.clone();
                        this.edit(None, cx, |r| r.palette = p);
                    }))
                    .child(div().w(px(9.0)).h(px(9.0)).bg(ink))
                    .child(div().w(px(9.0)).h(px(9.0)).bg(accent)),
            );
        }
        grid
    }

    fn render_colours(&self, role: Control, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let current = controls::role_color(&self.recipe, role);
        let stock = controls::stock_colors(role);
        let own = !stock.iter().any(|(_, c)| *c == current);
        // A gap that keeps every stock accent and one's own on one line.
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(3.0))
            .pt(px(6.0));
        for (i, (from, c)) in stock.into_iter().enumerate() {
            let chosen = c == current;
            let line2 = theme.line2;
            row = row.child(
                div()
                    .id(id(role_name(role), i))
                    .w(px(20.0))
                    .h(px(20.0))
                    .p(px(2.0))
                    .border_1()
                    .border_color(if chosen { theme.sig } else { theme.line })
                    .cursor_pointer()
                    .hover(move |s| s.border_color(line2))
                    .tooltip(fl_tooltip(format!("{c} · {from}"), None, theme))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focused = role;
                        this.edit(None, cx, |r| controls::set_role_color(r, role, c));
                    }))
                    .child(div().size_full().bg(hsla(c))),
            );
        }
        if own {
            // A colour of one's own, chosen; a click mixes it further.
            row = row.child(
                div()
                    .id(id("own", role as usize))
                    .w(px(20.0))
                    .h(px(20.0))
                    .p(px(2.0))
                    .border_1()
                    .border_color(theme.sig)
                    .cursor_pointer()
                    .tooltip(fl_tooltip(format!("{current} · your own"), None, theme))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.mixer.as_ref().is_some_and(|m| m.role == role) {
                            this.toggle_mixer(role, cx);
                        }
                    }))
                    .child(div().size_full().bg(hsla(current))),
            );
        }
        row
    }

    /// The mixer's hex field, and the colour it makes.
    fn render_hex(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let Some(m) = &self.mixer else {
            return div();
        };
        let focused = self.focused == Control::MixHex;
        let field = div()
            .id("mix-hex")
            .relative()
            .flex_1()
            .min_w_0()
            .h(theme.sp(26.0))
            .px(px(7.0))
            .flex()
            .items_center()
            .bg(theme.bg)
            .font_family(FONT_MONO)
            .fl_field_edge(FieldState::focused(focused).error(m.error), theme)
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| {
                    this.on_hex_down(event, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div().flex_1().min_w_0().child(
                    m.hex
                        .render_content("#rrggbb", focused, false, false, 12.0, 18.0, theme),
                ),
            );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .w(px(LABEL_WIDTH - MIX_INDENT))
                    .flex_shrink_0()
                    .text_size(theme.sz(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.ink)
                    .child(Control::MixHex.label()),
            )
            .child(field)
            .child(
                div()
                    .w(px(VALUE_WIDTH))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .w(px(20.0))
                            .h(px(20.0))
                            .border_1()
                            .border_color(theme.line2)
                            .bg(hsla(m.color())),
                    ),
            )
    }

    /// One control's row: its label and value, and what changes it.
    fn render_row(
        &self,
        control: Control,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let r = &self.recipe;
        let body: Div = match control {
            Control::Preset => self.render_presets(theme, cx),
            Control::Foreground => {
                let current = r.foreground.effect;
                let mut list = chips().pt(px(6.0));
                for (i, e) in Foreground::ALL.into_iter().enumerate() {
                    list = list.child(chip(id("fg", i), e.label(), e == current, theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.focused = Control::Foreground;
                            this.edit(None, cx, |r| {
                                r.foreground.effect = e;
                                r.name = r.describe();
                            });
                        }),
                    ));
                }
                div()
                    .child(row_heading("Effect", current.label(), theme))
                    .child(list)
                    .child(summary(current.summary(), theme))
            }
            Control::Background => {
                let current = r.background.effect;
                let mut list = chips().pt(px(6.0));
                for (i, e) in Background::ALL.into_iter().enumerate() {
                    list = list.child(chip(id("bg", i), e.label(), e == current, theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.focused = Control::Background;
                            this.edit(None, cx, |r| {
                                r.background.effect = e;
                                r.name = r.describe();
                            });
                        }),
                    ));
                }
                div()
                    .child(row_heading("Effect", current.label(), theme))
                    .child(list)
                    .child(summary(current.summary(), theme))
            }
            Control::FgTurn => {
                let mut list = chips();
                for (i, turn) in controls::TURNS.into_iter().enumerate() {
                    list = list.child(
                        chip(
                            id("turn", i),
                            degrees(turn),
                            r.foreground.turn == turn,
                            theme,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.focused = Control::FgTurn;
                            this.edit(None, cx, |r| r.foreground.turn = turn);
                        })),
                    );
                }
                inline_row(control.label(), list, theme)
            }
            Control::FgMirror => {
                let mut list = chips();
                for (i, (label, on)) in [("Off", false), ("On", true)].into_iter().enumerate() {
                    list = list.child(
                        chip(id("mirror", i), label, r.foreground.mirror == on, theme).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.focused = Control::FgMirror;
                                this.edit(None, cx, |r| r.foreground.mirror = on);
                            }),
                        ),
                    );
                }
                inline_row(control.label(), list, theme)
            }
            Control::BgTone => {
                let mut list = chips();
                for (i, tone) in controls::TONES.into_iter().enumerate() {
                    list = list.child(
                        chip(
                            id("tone", i),
                            controls::tone_label(tone),
                            r.background.tone == tone,
                            theme,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.focused = Control::BgTone;
                            this.edit(None, cx, |r| r.background.tone = tone);
                        })),
                    );
                }
                inline_row(control.label(), list, theme)
            }
            Control::BgFade => {
                let mut list = chips().pt(px(6.0));
                for (i, fade) in Fade::ALL.into_iter().enumerate() {
                    list = list.child(
                        chip(
                            id("fade", i),
                            fade_label(fade),
                            r.background.fade == fade,
                            theme,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.focused = Control::BgFade;
                            this.edit(None, cx, |r| r.background.fade = fade);
                        })),
                    );
                }
                div()
                    .child(row_heading("Fade", fade_label(r.background.fade), theme))
                    .child(list)
            }
            Control::Palette => div()
                .child(row_heading(
                    "Palette",
                    if r.palette.name.is_empty() {
                        "Own mix".to_string()
                    } else {
                        r.palette.name.clone()
                    },
                    theme,
                ))
                .child(self.render_palettes(theme, cx)),
            Control::Ground | Control::Ink | Control::Accent => {
                let mixing = self.mixer.as_ref().is_some_and(|m| m.role == control);
                let mix = chip(id("mix", control as usize), "Mix", mixing, theme)
                    .h(px(20.0))
                    .tooltip(fl_tooltip(
                        "Mix a colour of your own",
                        Some("Enter".into()),
                        theme,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_mixer(control, cx)));
                div()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(theme.sz(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink)
                                    .child(control.label()),
                            )
                            .child(row_value(
                                controls::role_color(r, control).to_string(),
                                theme,
                            ))
                            .child(mix),
                    )
                    .child(self.render_colours(control, theme, cx))
            }
            Control::MixHex => self.render_hex(theme, cx),
            Control::Size => {
                let (w, h) = self.size();
                let mut list = chips().pt(px(6.0));
                for (i, choice) in self.size_choices().into_iter().enumerate() {
                    let size = choice.size;
                    list = list.child(
                        chip(id("size", i), choice.label, self.size_choice == size, theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.focused = Control::Size;
                                this.set_size(size, cx);
                            })),
                    );
                }
                div()
                    .child(row_heading("Size", format!("{w}×{h}"), theme))
                    .child(list)
            }
            _ => self.render_slider(control, theme, cx),
        };
        let focused = control == self.focused;
        let indent = if control.is_mix() { MIX_INDENT } else { 0.0 };
        div()
            .id(id("row", control as usize))
            .w_full()
            .pl(px(ROW_PAD_L + indent))
            .pr(px(ROW_PAD_R))
            // A slider's track takes most of its row, so it is easy to hit.
            .py(px(if control.slider().is_some() { 3.0 } else { 7.0 }))
            .border_l_2()
            .border_color(if focused {
                theme.sig
            } else {
                gpui::transparent_black()
            })
            .when(focused, |d| d.bg(theme.selected))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if this.focused != control {
                        this.focused = control;
                        cx.notify();
                    }
                }),
            )
            .child(body)
            .into_any_element()
    }

    fn render_output_buttons(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let button = |id: &'static str, label: &'static str, kbd: &'static str| {
            fl_button(id, label, None, ButtonVariant::Secondary, theme)
                .flex_1()
                .tooltip(fl_tooltip(label, Some(kbd.into()), theme))
        };
        div()
            .px(px(ROW_PAD_L + 2.0))
            .pr(px(ROW_PAD_R))
            .pt(px(10.0))
            .pb(px(18.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(
                        button("btn-save", "Save PNG…", "Ctrl+S")
                            .on_click(cx.listener(|this, _, _, cx| this.save_png_dialog(cx))),
                    )
                    .child(
                        button("btn-export", "Every size…", "Ctrl+E")
                            .on_click(cx.listener(|this, _, _, cx| this.export_sizes_dialog(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(
                        button("btn-save-recipe", "Save recipe…", "Ctrl+Shift+S")
                            .on_click(cx.listener(|this, _, _, cx| this.save_recipe_dialog(cx))),
                    )
                    .child(
                        button("btn-open-recipe", "Open recipe…", "Ctrl+O")
                            .on_click(cx.listener(|this, _, _, cx| this.open_recipe_dialog(cx))),
                    ),
            )
    }

    fn render_panel(&mut self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let mut body = div().id("panel-body").flex().flex_col();
        let mut section = None;
        let mut ix = 0;
        self.row_ix.clear();
        for control in self.rows() {
            if section != Some(control.section()) {
                section = Some(control.section());
                body = body.child(section_header(control.section(), theme));
                ix += 1;
            }
            self.row_ix.insert(control, ix);
            body = body.child(self.render_row(control, theme, cx));
            ix += 1;
        }
        body = body.child(self.render_output_buttons(theme, cx));
        div()
            .w(px(PANEL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .bg(theme.surf)
            .border_r_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .child(fl_yscroll_overlay(&self.panel_scroll, theme, "panel-scroll", body).flex_1())
    }

    fn render_preview(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let dragging = matches!(self.drag, Some(Drag::Subject { .. } | Drag::Pan { .. }));
        let movable =
            self.view == View::Actual || self.recipe.foreground.effect != Foreground::None;
        let paint = PreviewPaint {
            image: self.preview.as_ref().map(|p| (p.image.clone(), p.job)),
            view: self.view,
            size: self.size(),
            centre: self.centre,
            ground: hsla(self.recipe.palette.ground),
            frame: theme.line,
            marks: if dragging { theme.sig } else { theme.line2 },
        };
        let pane = self.pane.clone();
        div()
            .id("preview")
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.bg)
            .when(movable, |d| {
                d.cursor(if dragging {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.on_preview_down(event, window, cx)),
            )
            .on_scroll_wheel(
                cx.listener(|this, event, window, cx| this.on_preview_scroll(event, window, cx)),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        if pane.get() != Some(bounds) {
                            pane.set(Some(bounds));
                            // The preview is rendered for the pane's size.
                            window.request_animation_frame();
                        }
                    },
                    move |bounds, _, window, _| paint_preview(bounds, &paint, window),
                )
                .size_full(),
            )
    }

    fn render_status_bar(&self, theme: &FilamentTheme, window: &Window) -> Div {
        let (w, h) = self.size();
        let geom = Geometry::for_scale(self.recipe.dots.size.max(0.05) * w.min(h) as f32 / SHEET);
        let view = match self.view {
            View::Fit => match self.pane.get() {
                Some(pane) => {
                    let (_, dw, _) = fit_rect(pane, window.scale_factor(), (w, h));
                    format!("Fit {:.0}%", dw as f32 / w as f32 * 100.0)
                }
                None => "Fit".to_string(),
            },
            View::Actual => "Actual size".to_string(),
        };
        let hint = |key: &'static str, what: &'static str| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .child(fl_kbd(key, theme))
                .child(what)
        };
        div()
            .w_full()
            .h(theme.sp(30.0))
            .flex_shrink_0()
            .px(px(14.0))
            .bg(theme.surf)
            .border_t_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .text_size(theme.sz(11.5))
            .text_color(theme.mute)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("{w} × {h} · {view} · dots {} px", geom.dot)),
            )
            .child(match self.notice.clone() {
                Some(notice) => div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_color(theme.ink)
                    .child(div().w(px(6.0)).h(px(6.0)).bg(theme.sig))
                    .child(notice),
                None => {
                    let focused = self.focused;
                    let hints = div()
                        .flex_shrink_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(hint("↑↓", "choose"));
                    if focused == Control::MixHex {
                        hints
                            .child(hint("Enter", "set"))
                            .child(hint("Esc", "close"))
                            .child(hint("Ctrl+Z", "undo"))
                    } else if focused.is_mix() {
                        hints
                            .child(hint("←→", "change"))
                            .child(hint("Esc", "close"))
                            .child(hint("Ctrl+Z", "undo"))
                    } else if focused.is_colour() {
                        hints
                            .child(hint("←→", "change"))
                            .child(hint("Enter", "mix"))
                            .child(hint("Ctrl+Z", "undo"))
                    } else {
                        hints
                            .child(hint("←→", "change"))
                            .child(hint("R", "shuffle"))
                            .child(hint(
                                "Z",
                                match self.view {
                                    View::Fit => "actual size",
                                    View::Actual => "fit",
                                },
                            ))
                            .child(hint("Ctrl+Z", "undo"))
                    }
                }
            })
    }
}

fn summary(text: &'static str, theme: &FilamentTheme) -> Div {
    div()
        .pt(px(6.0))
        .text_size(theme.sz(11.5))
        .line_height(theme.sz(16.0))
        .text_color(theme.mute)
        .child(text)
}

/// A row whose options sit beside its label.
fn inline_row(label: &'static str, options: Div, theme: &FilamentTheme) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .w(px(LABEL_WIDTH))
                .flex_shrink_0()
                .text_size(theme.sz(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink)
                .child(label),
        )
        .child(options)
}

impl Render for WallpapersApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.settle_mixer();
        self.ensure_preview(window, cx);
        self.ensure_thumbs(window, cx);
        let theme = FilamentTheme::from_mode(self.theme_mode);
        let is_csd = matches!(window.window_decorations(), Decorations::Client { .. });
        let (l, t, r, b) =
            filament_ui::csd_edge_insets(window.window_decorations(), window.is_maximized());
        let has_inset = [l, t, r, b].iter().any(|v| *v > px(0.0));
        // Built first: what is under the dialog stays out of Tab order.
        let settings = self.settings_open.then(|| self.render_settings(&theme, cx));
        let _inert = filament_ui::fl_inert_scope(self.settings_open);

        let frame = div()
            .id("filament-wallpapers-root")
            .font_family(FONT_SANS)
            .fl_focus_root(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.bg)
            .text_color(theme.ink)
            .flex()
            .flex_col()
            .when(is_csd && has_inset, |d| {
                d.border_1().border_color(theme.line)
            })
            .child(self.render_title_bar(&theme, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(self.render_panel(&theme, cx))
                    .child(self.render_preview(&theme, cx)),
            )
            .child(self.render_status_bar(&theme, window))
            .children(settings);

        fl_window_resize_frame(frame, window)
    }
}
