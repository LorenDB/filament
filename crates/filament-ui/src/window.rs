//! Client-side window chrome: the resize border around a client-decorated
//! window, and the minimize, maximize and close buttons of its title bar.

use crate::components::fl_window_maximize_glyph;
use crate::icons::{Icon, fl_icon};
use crate::tokens::FilamentTheme;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, CursorStyle, Decorations, Div, MouseButton, Pixels,
    ResizeEdge, Size, Window, div, point, prelude::*, px,
};

/// Width of the resize border around a floating client-decorated window.
pub const RESIZE_INSET: f32 = 8.0;

/// The resize border's width on each side (left, top, right, bottom): none
/// while maximized, with server-side decorations, or on an edge the window
/// is tiled against.
pub fn csd_edge_insets(
    decorations: Decorations,
    maximized: bool,
) -> (Pixels, Pixels, Pixels, Pixels) {
    let zero = px(0.0);
    if maximized {
        return (zero, zero, zero, zero);
    }
    match decorations {
        Decorations::Server => (zero, zero, zero, zero),
        Decorations::Client { tiling } => {
            let inset = px(RESIZE_INSET);
            let edge = |tiled: bool| if tiled { zero } else { inset };
            (
                edge(tiling.left),
                edge(tiling.top),
                edge(tiling.right),
                edge(tiling.bottom),
            )
        }
    }
}

/// The part of the window inside the resize border, where the app paints.
pub fn app_frame_bounds(
    viewport: Size<Pixels>,
    decorations: Decorations,
    maximized: bool,
) -> Bounds<Pixels> {
    let (left, top, right, bottom) = csd_edge_insets(decorations, maximized);
    Bounds::from_corners(
        point(left, top),
        point(
            (viewport.width - right).max(left),
            (viewport.height - bottom).max(top),
        ),
    )
}

/// `frame` inside the window's resize border, with a resize handle on each
/// edge and corner that has one. Without a border, `frame` as it is.
pub fn fl_window_resize_frame(frame: impl IntoElement, window: &Window) -> AnyElement {
    let (left, top, right, bottom) =
        csd_edge_insets(window.window_decorations(), window.is_maximized());
    let zero = px(0.0);
    if left == zero && top == zero && right == zero && bottom == zero {
        return frame.into_any_element();
    }
    let handle = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div()
            .id(id)
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            })
            .absolute()
    };
    let (up_down, left_right) = (CursorStyle::ResizeUpDown, CursorStyle::ResizeLeftRight);
    let (nw_se, ne_sw) = (
        CursorStyle::ResizeUpLeftDownRight,
        CursorStyle::ResizeUpRightDownLeft,
    );
    div()
        .size_full()
        .flex()
        .flex_col()
        .pl(left)
        .pt(top)
        .pr(right)
        .pb(bottom)
        .relative()
        .child(frame)
        .when(top > zero, |d| {
            d.child(
                handle("rz-n", ResizeEdge::Top, up_down)
                    .top_0()
                    .left(left)
                    .right(right)
                    .h(top),
            )
        })
        .when(bottom > zero, |d| {
            d.child(
                handle("rz-s", ResizeEdge::Bottom, up_down)
                    .bottom_0()
                    .left(left)
                    .right(right)
                    .h(bottom),
            )
        })
        .when(left > zero, |d| {
            d.child(
                handle("rz-w", ResizeEdge::Left, left_right)
                    .left_0()
                    .top(top)
                    .bottom(bottom)
                    .w(left),
            )
        })
        .when(right > zero, |d| {
            d.child(
                handle("rz-e", ResizeEdge::Right, left_right)
                    .right_0()
                    .top(top)
                    .bottom(bottom)
                    .w(right),
            )
        })
        .when(top > zero && left > zero, |d| {
            d.child(
                handle("rz-nw", ResizeEdge::TopLeft, nw_se)
                    .top_0()
                    .left_0()
                    .w(left)
                    .h(top),
            )
        })
        .when(top > zero && right > zero, |d| {
            d.child(
                handle("rz-ne", ResizeEdge::TopRight, ne_sw)
                    .top_0()
                    .right_0()
                    .w(right)
                    .h(top),
            )
        })
        .when(bottom > zero && left > zero, |d| {
            d.child(
                handle("rz-sw", ResizeEdge::BottomLeft, ne_sw)
                    .bottom_0()
                    .left_0()
                    .w(left)
                    .h(bottom),
            )
        })
        .when(bottom > zero && right > zero, |d| {
            d.child(
                handle("rz-se", ResizeEdge::BottomRight, nw_se)
                    .bottom_0()
                    .right_0()
                    .w(right)
                    .h(bottom),
            )
        })
        .into_any_element()
}

/// A divider, then minimize, maximize/restore and close buttons, for the
/// right end of a client-side title bar. `on_close` decides whether and how
/// the window closes.
pub fn fl_window_controls(
    theme: &FilamentTheme,
    is_maximized: bool,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(div().w(px(1.0)).h(px(18.0)).mx(px(4.0)).bg(theme.line))
        .child(
            div()
                .id("win-min")
                .w(px(36.0))
                .h(theme.sp(44.0))
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.mute)
                .hover(|s| s.bg(theme.hover).text_color(theme.ink))
                .active(|s| s.bg(theme.pressed))
                .cursor_pointer()
                .on_click(|_, window, _| window.minimize_window())
                .child(div().w(px(10.0)).h(px(1.5)).bg(theme.mute)),
        )
        .child(
            div()
                .id("win-max")
                .w(px(36.0))
                .h(theme.sp(44.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(theme.hover))
                .active(|s| s.bg(theme.pressed))
                .cursor_pointer()
                .on_click(|_, window, _| window.zoom_window())
                .child(fl_window_maximize_glyph(is_maximized, theme.mute)),
        )
        .child(
            div()
                .id("win-close")
                .w(px(40.0))
                .h(theme.sp(44.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(theme.danger_fill))
                .active(|s| s.bg(theme.danger_fill.opacity(0.8)))
                .cursor_pointer()
                .on_click(on_close)
                .child(fl_icon(Icon::Close, 13.0, theme.mute)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Tiling, size};

    #[test]
    fn the_resize_border_skips_tiled_edges_and_maximized_windows() {
        let floating = Decorations::Client {
            tiling: Tiling::default(),
        };
        let inset = px(RESIZE_INSET);
        assert_eq!(
            csd_edge_insets(floating, false),
            (inset, inset, inset, inset)
        );
        assert_eq!(csd_edge_insets(floating, true).0, px(0.0));
        assert_eq!(csd_edge_insets(Decorations::Server, false).1, px(0.0));
        let left_tiled = Decorations::Client {
            tiling: Tiling {
                left: true,
                ..Tiling::default()
            },
        };
        let frame = app_frame_bounds(size(px(800.0), px(600.0)), left_tiled, false);
        assert_eq!(frame.origin, point(px(0.0), inset));
        assert_eq!(frame.size, size(px(800.0) - inset, px(600.0) - inset * 2.0));
    }
}
