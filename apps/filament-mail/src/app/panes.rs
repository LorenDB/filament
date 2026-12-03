//! Pane layout: how many panes the window has room for, the saved widths of the
//! folder rail and thread list, the dividers that resize them, and collapsing the
//! rail (or, without room for it, opening it as a drawer).

use super::*;

/// Width limits at 100% zoom. The reading pane keeps at least `READER_MIN_WIDTH`.
const RAIL_MIN_WIDTH: f32 = 160.0;
const RAIL_MAX_WIDTH: f32 = 420.0;
const LIST_MIN_WIDTH: f32 = 240.0;
const LIST_MAX_WIDTH: f32 = 640.0;
const READER_MIN_WIDTH: f32 = 360.0;

/// From this width (at 100% zoom) the folder rail fits beside the list and the
/// reader: a 240px rail, a list of about 310px and a reader of about 550px, in
/// which Reply, Reply all and Forward share a row and a line of a message holds
/// about 60 characters.
pub(super) const WIDE_LAYOUT_WIDTH: f32 = 1100.0;
/// Below this height (a phone on its side) one pane at a time beats two short
/// ones, unless the window is wide enough for all three.
pub(super) const SHORT_LAYOUT_HEIGHT: f32 = 480.0;
/// With two panes the list takes 40% of the window within these widths, and the
/// reader keeps at least `MEDIUM_READER_MIN_WIDTH`: together they need the phone
/// layout's breakpoint, `MOBILE_BREAKPOINT_WIDTH`.
const MEDIUM_LIST_WIDTH: (f32, f32) = (300.0, 400.0);
const MEDIUM_READER_MIN_WIDTH: f32 = 420.0;
/// Default width of the folder rail when it opens as a drawer.
const RAIL_DRAWER_WIDTH: f32 = 260.0;

/// How many panes the window has room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LayoutClass {
    /// One pane at a time under the phone top bar; the folders are in a drawer.
    Phone,
    /// The list and the reader; the folder rail opens as a drawer over the list.
    Medium,
    /// The folder rail, the list and the reader.
    Wide,
}

impl LayoutClass {
    /// `width` and `height` are the window's, less any safe-area insets (but not
    /// the on-screen keyboard). Zooming scales the breakpoints with the panes.
    pub(super) fn for_size(width: f32, height: f32, scale: f32) -> Self {
        let factor = scale.clamp(0.9, 1.25);
        let wide = width >= WIDE_LAYOUT_WIDTH * factor;
        if width < MOBILE_BREAKPOINT_WIDTH * factor || (height < SHORT_LAYOUT_HEIGHT && !wide) {
            Self::Phone
        } else if wide {
            Self::Wide
        } else {
            Self::Medium
        }
    }
}

/// The list's default width in the two-pane layout.
pub(super) fn medium_list_width(width: f32, factor: f32) -> f32 {
    (width * 0.4)
        .clamp(MEDIUM_LIST_WIDTH.0 * factor, MEDIUM_LIST_WIDTH.1 * factor)
        .min(width - MEDIUM_READER_MIN_WIDTH * factor)
        .max(LIST_MIN_WIDTH * factor)
}
/// Width of the invisible grab strip over a divider.
const DIVIDER_GRAB: f32 = 7.0;
/// Pane state is written this long after the last drag.
const PANE_SAVE_DELAY: Duration = Duration::from_millis(500);

/// The widths a layout uses once the person's saved choices are applied to the
/// defaults for this window width. `rail_w` is 0 while the rail is collapsed or
/// in a drawer; its saved width and collapse wait for the next wide window.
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
    let two_panes = base.class == LayoutClass::Medium;
    let rail_w = if state.rail_collapsed || two_panes {
        0.0
    } else {
        state.rail_width.map_or(base.rail_w, |w| {
            w.clamp(RAIL_MIN_WIDTH * factor, RAIL_MAX_WIDTH * factor)
        })
    };
    let reader_min = if two_panes {
        MEDIUM_READER_MIN_WIDTH
    } else {
        READER_MIN_WIDTH
    };
    let list_max = (width - rail_w - reader_min * factor).max(LIST_MIN_WIDTH * factor);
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
    /// Shows or hides the folders: the rail beside the list in a wide window, the
    /// drawer otherwise (leaving the wide layout's choice alone).
    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.layout_class != LayoutClass::Wide {
            let open = !self.mobile_drawer_open;
            self.set_mobile_drawer(open, cx);
            return;
        }
        self.pane_state.rail_collapsed = !self.pane_state.rail_collapsed;
        self.save_pane_state();
        cx.notify();
    }

    /// Closes the folder drawer, if it is open.
    pub(super) fn close_drawer(&mut self, cx: &mut Context<Self>) {
        if self.mobile_drawer_open {
            self.set_mobile_drawer(false, cx);
        }
    }

    /// The folder rail as a drawer over the list, for the two-pane layout. It
    /// slides with the phone drawer's animation, and choosing a folder, an
    /// account or Compose closes it.
    pub(super) fn render_rail_drawer(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let factor = theme.scale.clamp(0.9, 1.25);
        let width = self
            .pane_state
            .rail_width
            .map_or(RAIL_DRAWER_WIDTH * factor, |w| {
                w.clamp(RAIL_MIN_WIDTH * factor, RAIL_MAX_WIDTH * factor)
            })
            .min(viewport_w - 56.0);
        let progress = self.mobile_drawer_anim.value().clamp(0.0, 1.0);
        let scrim = gpui::Hsla {
            a: theme.scrim.a * progress,
            ..theme.scrim
        };
        div()
            .id("rail-drawer")
            .absolute()
            .inset_0()
            .overflow_hidden()
            .occlude()
            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, _, cx| {
                // A swipe to the left puts the drawer away.
                if this.mobile_drawer_open && !matches!(event.touch_phase, gpui::TouchPhase::Ended)
                {
                    let delta = event.delta.pixel_delta(px(20.0));
                    let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                    if dx < -24.0 && dx.abs() > dy.abs() * 1.4 {
                        this.set_mobile_drawer(false, cx);
                    }
                }
            }))
            .child(
                div()
                    .id("rail-drawer-scrim")
                    .absolute()
                    .inset_0()
                    .bg(scrim)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.set_mobile_drawer(false, cx)),
                    ),
            )
            .child(
                div()
                    .id("rail-drawer-panel")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(-width * (1.0 - progress)))
                    .w(px(width))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.render_left_rail(theme, width, cx)),
            )
            .into_any_element()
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
        let layout = resolve_layout(base(1150.0), &state, 1150.0, 1.0);
        assert_eq!(layout.rail_w, 300.0);
        assert!(1150.0 - layout.rail_w - layout.list_w >= READER_MIN_WIDTH);

        // Two panes leave the reader more room.
        let layout = resolve_layout(base(1000.0), &state, 1000.0, 1.0);
        assert_eq!(layout.rail_w, 0.0);
        assert!(1000.0 - layout.list_w >= MEDIUM_READER_MIN_WIDTH);
    }

    #[test]
    fn the_window_size_picks_how_many_panes_show() {
        let class = |w, h| LayoutClass::for_size(w, h, 1.0);
        assert_eq!(class(360.0, 720.0), LayoutClass::Phone);
        assert_eq!(class(719.0, 1280.0), LayoutClass::Phone);
        assert_eq!(class(720.0, 1280.0), LayoutClass::Medium);
        assert_eq!(class(1024.0, 768.0), LayoutClass::Medium);
        assert_eq!(class(1100.0, 768.0), LayoutClass::Wide);
        assert_eq!(class(1920.0, 1200.0), LayoutClass::Wide);
        // A phone on its side reads one pane at a time; a short wide window keeps three.
        assert_eq!(class(915.0, 412.0), LayoutClass::Phone);
        assert_eq!(class(1280.0, 400.0), LayoutClass::Wide);
        // Zooming in moves the breakpoints with the panes.
        let zoomed = |w| LayoutClass::for_size(w, 900.0, 1.25);
        assert_eq!(zoomed(1100.0), LayoutClass::Medium);
        assert_eq!(zoomed(800.0), LayoutClass::Phone);
    }

    #[test]
    fn two_panes_fit_from_the_phone_breakpoint_up() {
        for width in [720.0, 800.0, 1024.0, 1099.0] {
            let layout = base(width);
            assert_eq!(layout.class, LayoutClass::Medium, "{width}");
            assert_eq!(layout.rail_w, 0.0);
            assert!(
                layout.list_w >= MEDIUM_LIST_WIDTH.0,
                "list {} at {width}",
                layout.list_w
            );
            assert!(
                width - layout.list_w >= MEDIUM_READER_MIN_WIDTH,
                "reader {} at {width}",
                width - layout.list_w
            );
        }
        let wide = base(WIDE_LAYOUT_WIDTH);
        assert!(WIDE_LAYOUT_WIDTH - wide.rail_w - wide.list_w >= 520.0);
    }

    #[test]
    fn two_panes_keep_the_wide_layouts_rail_for_later() {
        let state = PaneState {
            rail_width: Some(300.0),
            list_width: Some(340.0),
            rail_collapsed: true,
        };
        let medium = resolve_layout(base(900.0), &state, 900.0, 1.0);
        assert_eq!((medium.rail_w, medium.list_w), (0.0, 340.0));
        let state = PaneState {
            rail_collapsed: false,
            ..state
        };
        let medium = resolve_layout(base(900.0), &state, 900.0, 1.0);
        assert_eq!(medium.rail_w, 0.0);
        let wide = resolve_layout(base(1400.0), &state, 1400.0, 1.0);
        assert_eq!((wide.rail_w, wide.list_w), (300.0, 340.0));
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
        assert_eq!(phone.class, LayoutClass::Phone);
        let state = PaneState {
            rail_width: Some(300.0),
            list_width: Some(300.0),
            rail_collapsed: true,
        };
        assert_eq!(resolve_layout(phone, &state, 400.0, 1.0), phone);
    }
}
