//! Visible scrollbars for GPUI scroll containers.
//!
//! GPUI scrolls `overflow: scroll` regions but does not paint a bar. These
//! helpers draw a square Filament thumb whenever the content overflows, and
//! compute how far a section header should stay pinned to the top of a viewport.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Axis, BorderStyle, Bounds, Corners, DispatchPhase, Div, Edges, ElementId, Hitbox,
    HitboxBehavior, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollHandle, Size, Stateful, canvas, div, point, px, quad, size,
};

use crate::tokens::FilamentTheme;

/// Thickness of the scrollbar track. Also the gutter reserved beside scrolling
/// content so the thumb does not cover it.
pub const SCROLLBAR_SIZE: f32 = 8.0;

const MIN_THUMB: f32 = 24.0;
const OVERFLOW_EPSILON: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarGeom {
    pub axis: Axis,
    pub track: Bounds<Pixels>,
    pub thumb: Bounds<Pixels>,
}

/// Thumb length and its distance from the start of a track of `track_len`.
///
/// `offset` is the scroll offset: 0 at the start, negative as the content moves
/// up or to the left. Returns `None` when the content fits in the track.
pub fn thumb_metrics(
    track_len: Pixels,
    max_offset: Pixels,
    offset: Pixels,
) -> Option<(Pixels, Pixels)> {
    if track_len <= px(1.0) || max_offset <= px(OVERFLOW_EPSILON) {
        return None;
    }
    let content = track_len + max_offset;
    let min_thumb = px(MIN_THUMB).min(track_len);
    let length = (track_len * (track_len / content)).max(min_thumb).min(track_len);
    let travel = (track_len - length).max(px(0.0));
    let fraction = ((-offset) / max_offset).clamp(0.0, 1.0);
    Some((length, fraction * travel))
}

/// Thumb position and grab offset for a click at `mouse` along the track.
///
/// `warp` is the Linux middle-click: the thumb's center jumps to the pointer.
/// A left click on the thumb keeps the grab point where the pointer landed so
/// the thumb does not jump; a left click on the track still centers it.
pub fn thumb_drag_origin(
    track_start: Pixels,
    thumb_start: Pixels,
    thumb_len: Pixels,
    track_len: Pixels,
    mouse: Pixels,
    on_thumb: bool,
    warp: bool,
) -> (Pixels, Pixels) {
    let grab = if warp || !on_thumb {
        thumb_len * 0.5
    } else {
        mouse - thumb_start
    };
    let travel = (track_len - thumb_len).max(px(0.0));
    let origin = (mouse - track_start - grab).max(px(0.0)).min(travel);
    (origin, grab)
}

/// Scroll offset that places the thumb `thumb_origin` pixels along the track.
pub fn offset_for_thumb_origin(
    track_len: Pixels,
    max_offset: Pixels,
    thumb_len: Pixels,
    thumb_origin: Pixels,
) -> Pixels {
    let travel = (track_len - thumb_len).max(px(0.0));
    if travel <= px(0.0) || max_offset <= px(0.0) {
        return px(0.0);
    }
    let fraction = (thumb_origin / travel).clamp(0.0, 1.0);
    -fraction * max_offset
}

fn along_point(p: Point<Pixels>, axis: Axis) -> Pixels {
    match axis {
        Axis::Horizontal => p.x,
        Axis::Vertical => p.y,
    }
}

fn along_size(s: Size<Pixels>, axis: Axis) -> Pixels {
    match axis {
        Axis::Horizontal => s.width,
        Axis::Vertical => s.height,
    }
}

fn set_along(handle: &ScrollHandle, axis: Axis, value: Pixels) {
    let current = handle.offset();
    handle.set_offset(match axis {
        Axis::Horizontal => point(value, current.y),
        Axis::Vertical => point(current.x, value),
    });
}

/// Vertical and horizontal bars for a viewport, in window coordinates.
/// A bar is omitted on an axis that does not overflow. When both overflow, each
/// track stops short of the corner so the thumbs do not overlap.
pub fn scrollbar_geoms(
    viewport: Bounds<Pixels>,
    offset: Point<Pixels>,
    max_offset: Size<Pixels>,
) -> Vec<ScrollbarGeom> {
    let thickness = px(SCROLLBAR_SIZE);
    if viewport.size.width <= thickness || viewport.size.height <= thickness {
        return Vec::new();
    }
    let show_x = max_offset.width > px(OVERFLOW_EPSILON);
    let show_y = max_offset.height > px(OVERFLOW_EPSILON);
    let mut bars = Vec::new();

    if show_y
        && let Some((thumb_len, thumb_origin)) = thumb_metrics(
            viewport.size.height - if show_x { thickness } else { px(0.0) },
            max_offset.height,
            offset.y,
        )
    {
        let track_len = viewport.size.height - if show_x { thickness } else { px(0.0) };
        let track = Bounds {
            origin: point(viewport.right() - thickness, viewport.top()),
            size: size(thickness, track_len),
        };
        let inset = px(1.0);
        bars.push(ScrollbarGeom {
            axis: Axis::Vertical,
            track,
            thumb: Bounds {
                origin: point(track.left() + inset, track.top() + thumb_origin),
                size: size((thickness - inset * 2.0).max(px(1.0)), thumb_len),
            },
        });
    }

    if show_x
        && let Some((thumb_len, thumb_origin)) = thumb_metrics(
            viewport.size.width - if show_y { thickness } else { px(0.0) },
            max_offset.width,
            offset.x,
        )
    {
        let track_len = viewport.size.width - if show_y { thickness } else { px(0.0) };
        let track = Bounds {
            origin: point(viewport.left(), viewport.bottom() - thickness),
            size: size(track_len, thickness),
        };
        let inset = px(1.0);
        bars.push(ScrollbarGeom {
            axis: Axis::Horizontal,
            track,
            thumb: Bounds {
                origin: point(track.left() + thumb_origin, track.top() + inset),
                size: size(thumb_len, (thickness - inset * 2.0).max(px(1.0))),
            },
        });
    }

    bars
}

/// The scroll offset of `handle`, clamped to the range its content can scroll.
///
/// GPUI adds each wheel delta to the offset unclamped and clamps it only in the next
/// prepaint, so during `render` a wheel event over content that fits (or is already at
/// an end) reads as scrolled. Anything positioned from the offset at render time, such
/// as a pinned header, should read it through this.
pub fn clamped_scroll_offset(handle: &ScrollHandle) -> Point<Pixels> {
    let max = handle.max_offset();
    let offset = handle.offset();
    point(
        offset.x.clamp(-max.width.max(px(0.0)), px(0.0)),
        offset.y.clamp(-max.height.max(px(0.0)), px(0.0)),
    )
}

/// How far a header that has reached the top of the viewport should slide.
///
/// Positions are in the scroll content's coordinate space (unscrolled layout).
/// `offset_y` is the scroll offset, 0 at rest and negative once the user has
/// scrolled down. Returns `None` while the header is still below the viewport
/// top, or once its section has moved fully above it. The value is 0 while the
/// header is pinned flush with the top, and negative while the following
/// section pushes it up and out.
pub fn sticky_header_translate(
    header_top: Pixels,
    header_height: Pixels,
    section_bottom: Pixels,
    offset_y: Pixels,
    viewport_top: Pixels,
) -> Option<Pixels> {
    if header_height <= px(0.0) {
        return None;
    }
    let painted_top = header_top + offset_y;
    let painted_bottom = section_bottom + offset_y;
    if painted_top >= viewport_top - px(OVERFLOW_EPSILON) {
        return None;
    }
    if painted_bottom <= viewport_top + px(OVERFLOW_EPSILON) {
        return None;
    }
    let space = painted_bottom - viewport_top;
    Some(if space < header_height {
        space - header_height
    } else {
        px(0.0)
    })
}

#[derive(Default)]
struct BarDrag {
    axis: Option<Axis>,
    grab: Pixels,
    /// Button that started the drag, so a different button's release leaves it alone.
    button: Option<MouseButton>,
    /// Whether the previous frame painted the thumb in its hot color.
    painted_hot: bool,
}

struct BarHit {
    axis: Axis,
    track: Bounds<Pixels>,
    thumb: Bounds<Pixels>,
    hitbox: Hitbox,
}

struct ScrollbarFrame {
    drag: Rc<RefCell<BarDrag>>,
    hits: Vec<BarHit>,
}

/// Overlay scrollbar for a region tracked by `handle`.
///
/// Put it after the scrolling element, inside a `relative` parent that shares
/// the scrollport's box. The bar is invisible until that axis overflows.
pub fn fl_scrollbar(
    id: impl Into<ElementId>,
    handle: &ScrollHandle,
    theme: &FilamentTheme,
) -> impl IntoElement {
    let handle_for_layout = handle.clone();
    let handle_for_input = handle.clone();
    let id = id.into();
            let track_color = gpui::transparent_black();
            let _ = theme.line;
            let thumb_color = theme.line2.opacity(0.65);
            let hot_color = theme.ink.opacity(0.85);

    canvas(
        move |_bounds, window, cx| {
            let handle = handle_for_layout;
            let drag = window
                .use_keyed_state(id, cx, |_, _| Rc::new(RefCell::new(BarDrag::default())))
                .read(cx)
                .clone();
            let geoms = scrollbar_geoms(handle.bounds(), handle.offset(), handle.max_offset());
            let hits = geoms
                .into_iter()
                .map(|geom| {
                    let hitbox =
                        window.insert_hitbox(geom.track, HitboxBehavior::BlockMouseExceptScroll);
                    BarHit {
                        axis: geom.axis,
                        track: geom.track,
                        thumb: geom.thumb,
                        hitbox,
                    }
                })
                .collect();
            ScrollbarFrame { drag, hits }
        },
        move |_bounds, frame, window, _cx| {
            let handle = handle_for_input;
            let ScrollbarFrame { drag, hits } = frame;
            if hits.is_empty() {
                let mut drag = drag.borrow_mut();
                drag.axis = None;
                drag.button = None;
                return;
            }

            let mouse = window.mouse_position();
            let dragging = drag.borrow().axis;
            let mut any_hot = false;
            for hit in &hits {
                let hot = dragging == Some(hit.axis) || hit.thumb.contains(&mouse);
                any_hot |= hit.thumb.contains(&mouse);
                if !track_color.is_transparent() {
                    window.paint_quad(gpui::fill(hit.track, track_color));
                }
                let radius = (hit.thumb.size.width.min(hit.thumb.size.height) * 0.5).max(px(2.0));
                window.paint_quad(quad(
                    hit.thumb,
                    Corners::all(radius),
                    if hot { hot_color } else { thumb_color },
                    Edges::default(),
                    gpui::transparent_black(),
                    BorderStyle::default(),
                ));
            }
            drag.borrow_mut().painted_hot = any_hot;

            let view = window.current_view();
            let handle_down = handle.clone();
            let drag_down = drag.clone();
            let hits_down = hits
                .iter()
                .map(|hit| BarHit {
                    axis: hit.axis,
                    track: hit.track,
                    thumb: hit.thumb,
                    hitbox: hit.hitbox.clone(),
                })
                .collect::<Vec<_>>();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                // Middle-click warps the thumb under the pointer, which is what GTK
                // and Qt scrollbars do. Left-click drags the thumb or jumps the track.
                let warp = ev.button == MouseButton::Middle;
                if phase != DispatchPhase::Bubble
                    || (ev.button != MouseButton::Left && !warp)
                {
                    return;
                }
                let Some(hit) = hits_down.iter().find(|h| h.hitbox.is_hovered(window)) else {
                    return;
                };
                let axis = hit.axis;
                let mouse = along_point(ev.position, axis);
                let thumb_len = along_size(hit.thumb.size, axis);
                let track_len = along_size(hit.track.size, axis);
                let (origin, grab) = thumb_drag_origin(
                    along_point(hit.track.origin, axis),
                    along_point(hit.thumb.origin, axis),
                    thumb_len,
                    track_len,
                    mouse,
                    hit.thumb.contains(&ev.position),
                    warp,
                );
                let value = offset_for_thumb_origin(
                    track_len,
                    along_size(handle_down.max_offset(), axis),
                    thumb_len,
                    origin,
                );
                set_along(&handle_down, axis, value);
                {
                    let mut drag = drag_down.borrow_mut();
                    drag.axis = Some(axis);
                    drag.grab = grab;
                    drag.button = Some(ev.button);
                }
                cx.stop_propagation();
                cx.notify(view);
            });

            let handle_move = handle.clone();
            let drag_move = drag.clone();
            let hits_move = hits
                .iter()
                .map(|hit| (hit.thumb, hit.axis))
                .collect::<Vec<_>>();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if let Some(axis) = drag_move.borrow().axis {
                    let geoms =
                        scrollbar_geoms(handle_move.bounds(), handle_move.offset(), handle_move.max_offset());
                    let Some(geom) = geoms.into_iter().find(|g| g.axis == axis) else {
                        return;
                    };
                    let mouse = along_point(ev.position, axis);
                    let track_start = along_point(geom.track.origin, axis);
                    let track_len = along_size(geom.track.size, axis);
                    let thumb_len = along_size(geom.thumb.size, axis);
                    let grab = drag_move.borrow().grab;
                    let travel = (track_len - thumb_len).max(px(0.0));
                    let origin = (mouse - track_start - grab).max(px(0.0)).min(travel);
                    let value = offset_for_thumb_origin(
                        track_len,
                        along_size(handle_move.max_offset(), axis),
                        thumb_len,
                        origin,
                    );
                    set_along(&handle_move, axis, value);
                    cx.stop_propagation();
                    cx.notify(view);
                    return;
                }
                let hot = hits_move.iter().any(|(thumb, _)| thumb.contains(&ev.position));
                if drag_move.borrow().painted_hot != hot {
                    cx.notify(view);
                }
            });

            let drag_up = drag.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let owns_drag = drag_up.borrow().axis.is_some()
                    && drag_up.borrow().button == Some(ev.button);
                if owns_drag {
                    let mut drag = drag_up.borrow_mut();
                    drag.axis = None;
                    drag.button = None;
                    // Swallow the release so a middle-click does not also paste
                    // the primary selection into whatever is underneath.
                    cx.stop_propagation();
                    cx.notify(view);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// Fills its parent on the vertical axis and scrolls `body`, with a scrollbar
/// when the content overflows. The caller gives the returned element its height
/// (`flex_1` in a bounded column, or an explicit height). A gutter as wide as the
/// bar is kept free on the right so the thumb never covers content.
pub fn fl_yscroll(
    handle: &ScrollHandle,
    theme: &FilamentTheme,
    bar_id: impl Into<ElementId>,
    body: Stateful<Div>,
) -> Div {
    yscroll(handle, theme, bar_id, body, true)
}

/// `fl_yscroll` without the gutter: the bar overlays the right edge of `body`, so
/// full-width rows (a selected row's fill) reach the edge whether or not the
/// content scrolls. Rows need at least `SCROLLBAR_SIZE` of right padding to keep
/// their text clear of the bar.
pub fn fl_yscroll_overlay(
    handle: &ScrollHandle,
    theme: &FilamentTheme,
    bar_id: impl Into<ElementId>,
    body: Stateful<Div>,
) -> Div {
    yscroll(handle, theme, bar_id, body, false)
}

fn yscroll(
    handle: &ScrollHandle,
    theme: &FilamentTheme,
    bar_id: impl Into<ElementId>,
    body: Stateful<Div>,
    gutter: bool,
) -> Div {
    let mut body = body
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .track_scroll(handle);
    if gutter {
        body = body.scrollbar_width(px(SCROLLBAR_SIZE));
    }
    div()
        .relative()
        .flex()
        .flex_col()
        .min_h_0()
        .w_full()
        .child(body)
        .child(fl_scrollbar(bar_id, handle, theme))
}

/// Sizes to `body` up to `max_h`, then scrolls, with a scrollbar when needed.
pub fn fl_yscroll_max(
    handle: &ScrollHandle,
    theme: &FilamentTheme,
    bar_id: impl Into<ElementId>,
    max_h: Pixels,
    body: Stateful<Div>,
) -> Div {
    let body = body
        .w_full()
        .max_h(max_h)
        .overflow_y_scroll()
        .scrollbar_width(px(SCROLLBAR_SIZE))
        .track_scroll(handle);
    div()
        .relative()
        .w_full()
        .max_h(max_h)
        .child(body)
        .child(fl_scrollbar(bar_id, handle, theme))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_starts_at_the_top_and_ends_at_the_bottom() {
        let (len, origin) = thumb_metrics(px(200.0), px(200.0), px(0.0)).unwrap();
        assert_eq!(len, px(100.0));
        assert_eq!(origin, px(0.0));
        let (len, origin) = thumb_metrics(px(200.0), px(200.0), px(-200.0)).unwrap();
        assert_eq!(len, px(100.0));
        assert_eq!(origin, px(100.0));
    }

    #[test]
    fn no_thumb_when_the_content_fits() {
        assert!(thumb_metrics(px(200.0), px(0.0), px(0.0)).is_none());
    }

    #[test]
    fn thumb_offset_round_trips() {
        let offset = offset_for_thumb_origin(px(200.0), px(200.0), px(100.0), px(50.0));
        assert_eq!(offset, px(-100.0));
    }

    #[test]
    fn middle_click_centers_the_thumb_on_the_pointer() {
        let (origin, grab) = thumb_drag_origin(
            px(0.0),
            px(10.0),
            px(40.0),
            px(200.0),
            px(100.0),
            false,
            true,
        );
        assert_eq!(grab, px(20.0));
        assert_eq!(origin, px(80.0));
        assert_eq!(origin + grab, px(100.0));
    }

    #[test]
    fn left_click_on_the_thumb_does_not_jump_it() {
        let (origin, grab) = thumb_drag_origin(
            px(0.0),
            px(80.0),
            px(40.0),
            px(200.0),
            px(90.0),
            true,
            false,
        );
        assert_eq!(grab, px(10.0));
        assert_eq!(origin, px(80.0));
    }

    #[test]
    fn vertical_track_sits_on_the_right_edge() {
        let bars = scrollbar_geoms(
            Bounds {
                origin: point(px(10.0), px(20.0)),
                size: size(px(100.0), px(80.0)),
            },
            point(px(0.0), px(0.0)),
            size(px(0.0), px(80.0)),
        );
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].axis, Axis::Vertical);
        assert_eq!(bars[0].track.right(), px(110.0));
        assert_eq!(bars[0].thumb.origin.y, px(20.0));
    }

    #[test]
    fn wheel_over_content_that_fits_reads_as_unscrolled() {
        // No layout yet: max_offset is zero, as for a message shorter than the pane.
        let handle = ScrollHandle::new();
        handle.set_offset(point(px(0.0), px(-30.0)));
        assert_eq!(clamped_scroll_offset(&handle), point(px(0.0), px(0.0)));
        handle.set_offset(point(px(0.0), px(12.0)));
        assert_eq!(clamped_scroll_offset(&handle), point(px(0.0), px(0.0)));
    }

    #[test]
    fn header_stays_in_flow_until_it_reaches_the_viewport() {
        assert!(
            sticky_header_translate(px(100.0), px(40.0), px(500.0), px(0.0), px(0.0)).is_none()
        );
    }

    #[test]
    fn header_pins_flush_once_scrolled_past() {
        assert_eq!(
            sticky_header_translate(px(100.0), px(40.0), px(800.0), px(-150.0), px(0.0)),
            Some(px(0.0))
        );
    }

    #[test]
    fn next_section_pushes_the_pinned_header_up() {
        assert_eq!(
            sticky_header_translate(px(100.0), px(40.0), px(200.0), px(-180.0), px(0.0)),
            Some(px(-20.0))
        );
    }

    #[test]
    fn header_releases_after_its_section_leaves() {
        assert!(
            sticky_header_translate(px(100.0), px(40.0), px(200.0), px(-200.0), px(0.0)).is_none()
        );
    }
}
