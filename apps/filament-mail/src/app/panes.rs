//! Pane layout: the saved widths of the folder rail and thread list, the dividers
//! that resize them, and collapsing the rail.

use super::*;

/// Width limits at 100% zoom. The reading pane keeps at least `READER_MIN_WIDTH`.
const RAIL_MIN_WIDTH: f32 = 160.0;
const RAIL_MAX_WIDTH: f32 = 420.0;
const LIST_MIN_WIDTH: f32 = 240.0;
const LIST_MAX_WIDTH: f32 = 640.0;
const READER_MIN_WIDTH: f32 = 360.0;
/// Width of the invisible grab strip over a divider.
const DIVIDER_GRAB: f32 = 7.0;
/// Pane state is written this long after the last drag.
const PANE_SAVE_DELAY: Duration = Duration::from_millis(500);

/// The widths a layout uses once the person's saved choices are applied to the
/// defaults for this window width. `rail_w` is 0 while the rail is collapsed.
pub(super) fn resolve_layout(
    base: PaneLayout,
    state: &PaneState,
    width: f32,
    scale: f32,
) -> PaneLayout {
    if base.mobile {
        return base;
    }
    let factor = scale.clamp(0.9, 1.25);
    let rail_w = if state.rail_collapsed {
        0.0
    } else {
        state.rail_width.map_or(base.rail_w, |w| {
            w.clamp(RAIL_MIN_WIDTH * factor, RAIL_MAX_WIDTH * factor)
        })
    };
    let list_max = (width - rail_w - READER_MIN_WIDTH * factor).max(LIST_MIN_WIDTH * factor);
    let list_w = state
        .list_width
        .map_or(base.list_w, |w| w.clamp(LIST_MIN_WIDTH * factor, LIST_MAX_WIDTH * factor))
        .min(list_max);
    PaneLayout {
        rail_w,
        list_w,
        ..base
    }
}

impl MailApp {
    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.pane_state.rail_collapsed = !self.pane_state.rail_collapsed;
        self.save_pane_state();
        cx.notify();
    }

    /// Writes the pane state now. Failing to is not worth interrupting anyone over.
    pub(super) fn save_pane_state(&mut self) {
        if let Err(err) = self.pane_state.save() {
            eprintln!("filament-mail: could not save pane widths: {err:#}");
        }
    }

    fn schedule_pane_save(&mut self, cx: &mut Context<Self>) {
        if self.pane_save_pending {
            return;
        }
        self.pane_save_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PANE_SAVE_DELAY).await;
            let _ = this.update(cx, |app, _| {
                app.pane_save_pending = false;
                app.save_pane_state();
            });
        })
        .detach();
    }

    fn begin_pane_drag(&mut self, pane: Pane, ev: &MouseDownEvent, width: f32, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if ev.click_count >= 2 {
            // Double-click puts the pane back to its default width.
            match pane {
                Pane::Rail => self.pane_state.rail_width = None,
                Pane::List => self.pane_state.list_width = None,
            }
            self.pane_drag = None;
            self.save_pane_state();
        } else {
            self.pane_drag = Some(PaneDrag {
                pane,
                start_x: f32::from(ev.position.x),
                start_width: width,
            });
        }
        cx.notify();
    }

    /// Follows the pointer while a divider is held. `false` when none is.
    pub(super) fn drag_pane(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.pane_drag else {
            return false;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.finish_pane_drag(cx);
            return true;
        }
        let width = (drag.start_width + f32::from(ev.position.x) - drag.start_x).round();
        let (min, max) = match drag.pane {
            Pane::Rail => (RAIL_MIN_WIDTH, RAIL_MAX_WIDTH),
            Pane::List => (LIST_MIN_WIDTH, LIST_MAX_WIDTH),
        };
        let width = Some(width.clamp(min, max));
        match drag.pane {
            Pane::Rail => self.pane_state.rail_width = width,
            Pane::List => self.pane_state.list_width = width,
        }
        self.schedule_pane_save(cx);
        cx.notify();
        true
    }

    pub(super) fn finish_pane_drag(&mut self, cx: &mut Context<Self>) {
        if self.pane_drag.take().is_some() {
            self.save_pane_state();
            cx.notify();
        }
    }

    /// An invisible, draggable strip over the border at `left`, in the row that
    /// holds the panes. `width` is the pane to its left.
    pub(super) fn render_pane_divider(
        &self,
        pane: Pane,
        left: f32,
        width: f32,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dragging = self.pane_drag.is_some_and(|d| d.pane == pane);
        let accent = theme.sig;
        div()
            .id(match pane {
                Pane::Rail => "divider-rail",
                Pane::List => "divider-list",
            })
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(left - DIVIDER_GRAB / 2.0))
            .w(px(DIVIDER_GRAB))
            .cursor(CursorStyle::ResizeLeftRight)
            .flex()
            .flex_row()
            .justify_center()
            .child(
                div()
                    .w(px(if dragging { 2.0 } else { 1.0 }))
                    .h_full()
                    .bg(if dragging {
                        accent
                    } else {
                        gpui::transparent_black()
                    }),
            )
            .hover(move |s| s.bg(accent.opacity(0.18)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.begin_pane_drag(pane, ev, width, cx)
                }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(width: f32) -> PaneLayout {
        PaneLayout::for_width_scaled(width, 1.0)
    }

    #[test]
    fn saved_widths_apply_within_limits() {
        let state = PaneState {
            rail_width: Some(300.0),
            list_width: Some(500.0),
            rail_collapsed: false,
        };
        let layout = resolve_layout(base(1600.0), &state, 1600.0, 1.0);
        assert_eq!((layout.rail_w, layout.list_w), (300.0, 500.0));

        // Absurd saved values are pulled back into range.
        let state = PaneState {
            rail_width: Some(2000.0),
            list_width: Some(10.0),
            rail_collapsed: false,
        };
        let layout = resolve_layout(base(1600.0), &state, 1600.0, 1.0);
        assert_eq!((layout.rail_w, layout.list_w), (RAIL_MAX_WIDTH, LIST_MIN_WIDTH));
    }

    #[test]
    fn the_list_never_squeezes_the_reading_pane() {
        let state = PaneState {
            rail_width: Some(300.0),
            list_width: Some(600.0),
            rail_collapsed: false,
        };
        let layout = resolve_layout(base(1000.0), &state, 1000.0, 1.0);
        assert!(1000.0 - layout.rail_w - layout.list_w >= READER_MIN_WIDTH);
    }

    #[test]
    fn collapsing_the_rail_gives_its_width_back() {
        let state = PaneState {
            rail_width: Some(300.0),
            list_width: None,
            rail_collapsed: true,
        };
        let layout = resolve_layout(base(1400.0), &state, 1400.0, 1.0);
        assert_eq!(layout.rail_w, 0.0);
        assert_eq!(layout.list_w, base(1400.0).list_w);
    }

    #[test]
    fn defaults_and_the_phone_layout_are_untouched() {
        let layout = resolve_layout(base(1400.0), &PaneState::default(), 1400.0, 1.0);
        assert_eq!(layout, base(1400.0));
        let phone = base(400.0);
        assert!(phone.mobile);
        let state = PaneState {
            rail_width: Some(300.0),
            list_width: Some(300.0),
            rail_collapsed: true,
        };
        assert_eq!(resolve_layout(phone, &state, 400.0, 1.0), phone);
    }
}
