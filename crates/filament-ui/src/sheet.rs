//! Filament `BottomSheet`: a full-width panel that rises from the window's bottom
//! edge over a scrim, for menus on a phone. It sits under the thumb, never runs off
//! the window the way a popover at the tap point can, and scrolls what does not fit.
//!
//! A tap on the scrim or a downward drag on the handle strip dismisses it; the owner
//! closes it on Escape (Android's Back arrives as Escape) and draws it above
//! everything else (`deferred`).

use crate::tokens::{FilamentTheme, SPACE_8};
use gpui::{
    App, ElementId, Pixels, Point, ScrollWheelEvent, Stateful, TouchPhase, Window, div, prelude::*,
    px, relative,
};
use std::rc::Rc;

/// Height of the strip at the top of a sheet that holds its drag handle.
pub const SHEET_HANDLE_STRIP: f32 = 24.0;
/// The share of the window's height the tallest sheet takes: the rest stays
/// visible above it, so it reads as a layer over the app.
const SHEET_MAX_HEIGHT: f32 = 0.9;
/// How far one step of a drag on the handle strip must pull down for the sheet to
/// go. A touch drag reports its first step once the finger has moved past the
/// touch slop, then a few pixels at a time.
const SHEET_DISMISS_PULL: f32 = 3.0;

/// Whether a drag `delta` (pixels, positive down) on the handle strip pulls the
/// sheet down far enough to dismiss it.
pub fn sheet_pulled_down(delta: Point<Pixels>, phase: TouchPhase) -> bool {
    let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
    !matches!(phase, TouchPhase::Ended) && dy >= SHEET_DISMISS_PULL && dy > dx.abs()
}

/// A bottom sheet holding `content` (e.g. an [`crate::fl_menu`] panel with its border
/// and width overridden), drawn over the whole of its parent (the window). What
/// does not fit in nine tenths of its height scrolls. `on_dismiss` runs on a tap
/// outside the sheet or a pull down on its handle.
pub fn fl_bottom_sheet(
    id: impl Into<ElementId>,
    theme: &FilamentTheme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    content: impl IntoElement,
) -> Stateful<gpui::Div> {
    let on_dismiss = Rc::new(on_dismiss);
    let dismiss_on_tap = on_dismiss.clone();
    let dismiss_on_pull = on_dismiss;

    let handle = div()
        .id("sheet-handle")
        .w_full()
        .h(px(SHEET_HANDLE_STRIP))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .on_scroll_wheel(move |ev: &ScrollWheelEvent, window, cx| {
            if sheet_pulled_down(ev.delta.pixel_delta(px(20.0)), ev.touch_phase) {
                cx.stop_propagation();
                dismiss_on_pull(window, cx);
            }
        })
        .child(div().w(px(36.0)).h(px(4.0)).bg(theme.line2));

    let panel = div()
        .id("sheet-panel")
        .w_full()
        .max_h(relative(SHEET_MAX_HEIGHT))
        .flex()
        .flex_col()
        .bg(theme.surf)
        // No shadow: a `line2` edge on `surf` over the scrim lifts the sheet.
        .border_t_1()
        .border_color(theme.line2)
        .occlude()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(handle)
        .child(
            div()
                .id("sheet-body")
                .w_full()
                .min_h_0()
                .flex_shrink()
                .overflow_y_scroll()
                .pb(px(SPACE_8))
                .child(content),
        );

    div()
        .id(id)
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .justify_end()
        .bg(theme.scrim)
        .occlude()
        .on_any_mouse_down(move |_, window, cx| {
            cx.stop_propagation();
            dismiss_on_tap(window, cx);
        })
        // The scrim swallows drags, so nothing under it scrolls.
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(panel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    #[test]
    fn only_a_pull_down_on_the_handle_dismisses() {
        let pull = |x: f32, y: f32| point(px(x), px(y));
        assert!(sheet_pulled_down(pull(0.0, 11.0), TouchPhase::Started));
        assert!(sheet_pulled_down(pull(2.0, 4.0), TouchPhase::Moved));
        // Up, sideways, too little, or the lift that ends a drag.
        assert!(!sheet_pulled_down(pull(0.0, -20.0), TouchPhase::Moved));
        assert!(!sheet_pulled_down(pull(30.0, 12.0), TouchPhase::Moved));
        assert!(!sheet_pulled_down(pull(0.0, 1.0), TouchPhase::Moved));
        assert!(!sheet_pulled_down(pull(0.0, 20.0), TouchPhase::Ended));
    }
}
