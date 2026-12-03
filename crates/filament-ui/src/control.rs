//! The states every Filament control shares: keyboard focus, disabled, and a text
//! field's focused and error edges.
//!
//! Keys go to one focus handle on each app's root element ([`FlFocusRoot`]), and the
//! app routes them: shortcuts, the text field it has made active. Buttons, icon
//! buttons and the other controls built by the `fl_*` helpers are Tab stops as well
//! ([`FlControl::fl_focusable`]). Tab moves focus from the root through the controls
//! and back to the root, Shift+Tab goes the other way, and Enter or Space presses the
//! focused control. A 1px `sig` ring [`FOCUS_RING_OFFSET`] outside its edge shows where
//! focus is.
//!
//! Only the keyboard puts focus on a control (CSS `:focus-visible`). Pressing one with
//! the mouse or a finger leaves focus where it was, so an editor keeps its caret and a
//! text field its input; a press anywhere takes focus back from a control to the root;
//! and GPUI draws the ring only while the window's last input was a key press. Mouse
//! and touch users never see a ring.

use std::cell::Cell;

use crate::tokens::{FilamentTheme, MARK};
use gpui::{
    App, Context, CursorStyle, Div, FocusHandle, Hsla, Keystroke, Stateful, Window, div,
    prelude::*, px,
};

/// Width of the keyboard focus ring: a hairline, like every edge.
pub const FOCUS_RING_WIDTH: f32 = 1.0;
/// Gap between a control's edge and its focus ring.
pub const FOCUS_RING_OFFSET: f32 = 2.0;
/// Opacity of a disabled control.
pub const DISABLED_OPACITY: f32 = 0.45;

thread_local! {
    /// How many [`InertScope`]s are open while elements are being built.
    static INERT_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// While it lives, controls the `fl_*` helpers build stay out of Tab order, like
/// HTML's `inert`: the window behind a modal dialog. Open one before building the
/// view under a dialog and drop it before building the dialog. `inert: false` opens
/// nothing, so a view can always hold one.
pub struct InertScope {
    open: bool,
}

/// See [`InertScope`].
pub fn fl_inert_scope(inert: bool) -> InertScope {
    if inert {
        INERT_DEPTH.with(|d| d.set(d.get() + 1));
    }
    InertScope { open: inert }
}

impl Drop for InertScope {
    fn drop(&mut self) {
        if self.open {
            INERT_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        }
    }
}

fn building_inert() -> bool {
    INERT_DEPTH.with(|d| d.get() > 0)
}

/// How a control takes part in keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardReach {
    /// Tab and Shift+Tab stop on it.
    pub tab_stop: bool,
    /// Enter and Space press it while it has focus.
    pub presses: bool,
    /// The focus ring is drawn while it has focus.
    pub ring: bool,
}

impl KeyboardReach {
    /// A control that is enabled (`!disabled`), built inside an [`InertScope`] or not.
    pub fn of(disabled: bool, inert: bool) -> Self {
        let live = !disabled && !inert;
        Self {
            tab_stop: live,
            presses: live,
            ring: live,
        }
    }
}

/// Builder methods for the `Stateful<Div>` a control helper returns, or a control an
/// app draws itself.
pub trait FlControl: Sized {
    /// Makes this a keyboard-reachable control: a Tab stop that Enter or Space presses
    /// (its `on_click` gets a [`gpui::ClickEvent::Keyboard`]), with the focus ring
    /// [`FOCUS_RING_OFFSET`] outside its edge while it has keyboard focus. The pointer
    /// never moves focus to it. The `fl_*` button helpers call this already.
    fn fl_focusable(self, theme: &FilamentTheme) -> Self;

    /// [`FlControl::fl_focusable`] with the ring drawn inside the edge, for a control
    /// that fills a row or sits in a clipped strip (tabs, rows, segments), where a
    /// ring outside would be cut off or overlap its neighbours.
    fn fl_focusable_inset(self, theme: &FilamentTheme) -> Self;

    /// While `disabled`, the control can't be used and says so without relying on
    /// colour: a dashed edge at [`DISABLED_OPACITY`], no hover or pressed fill, the
    /// not-allowed pointer, out of Tab order, and clicks, taps, Enter and Space do
    /// nothing. Its tooltip still shows. Call it after the control's own styles and
    /// `.hover()` / `.active()`; `on_click` can stay attached.
    fn fl_disabled(self, disabled: bool) -> Self;
}

impl FlControl for Stateful<Div> {
    fn fl_focusable(self, theme: &FilamentTheme) -> Self {
        focusable(self, theme.sig, FOCUS_RING_OFFSET)
    }

    fn fl_focusable_inset(self, theme: &FilamentTheme) -> Self {
        focusable(self, theme.sig, -(FOCUS_RING_OFFSET + FOCUS_RING_WIDTH))
    }

    fn fl_disabled(self, disabled: bool) -> Self {
        if !disabled {
            return self;
        }
        keyboard_reach(self, KeyboardReach::of(true, building_inert()), None)
            .border_dashed()
            .opacity(DISABLED_OPACITY)
            .cursor(CursorStyle::OperationNotAllowed)
            .hover(|s| s)
            .active(|s| s)
            // Swallow the press before the click (and anything under the control) sees it.
            .capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
    }
}

fn focusable(el: Stateful<Div>, ring: Hsla, offset: f32) -> Stateful<Div> {
    let reach = KeyboardReach::of(false, building_inert());
    keyboard_reach(el.tab_index(0), reach, Some((ring, offset)))
        // A press with the pointer leaves focus where it is (GPUI would move it here).
        .on_any_mouse_down(|_, window, _| window.prevent_default())
}

/// Applies `reach` to a control: its Tab stop, its ring (`ring`: colour and offset),
/// and whether Enter and Space press it.
fn keyboard_reach(
    el: Stateful<Div>,
    reach: KeyboardReach,
    ring: Option<(Hsla, f32)>,
) -> Stateful<Div> {
    let (color, offset) = match ring {
        Some(ring) if reach.ring => ring,
        _ => (gpui::transparent_black(), 0.0),
    };
    let el = el
        .tab_stop(reach.tab_stop)
        .focus_ring(color, px(FOCUS_RING_WIDTH), px(offset));
    if reach.presses {
        // GPUI presses a focused element when Enter or Space is released; the app's
        // key handler must not act on the key as well.
        el.on_key_down(|event, _, cx| {
            if is_press_key(&event.keystroke) {
                cx.stop_propagation();
            }
        })
    } else {
        // Not even if it still has focus from before it was disabled.
        el.capture_key_up(|_, window, _| window.prevent_default())
    }
}

/// Enter or Space without modifiers: the keys that press a focused control.
pub fn is_press_key(ks: &Keystroke) -> bool {
    matches!(ks.key.as_str(), "enter" | "space") && !ks.modifiers.modified()
}

/// The app's root element.
pub trait FlFocusRoot: InteractiveElement + Sized {
    /// Tracks `root`, the app's own focus handle, makes it the first stop in Tab order
    /// (Tab from the last control comes back to it), and gives focus back to it when
    /// the pointer presses anywhere in the window while a control has keyboard focus.
    fn fl_focus_root(self, root: &FocusHandle) -> Self {
        let home = root.clone();
        self.track_focus(&root.clone().tab_stop(true))
            .capture_any_mouse_down(move |_, window, cx| {
                if fl_control_focused(&home, window, cx) {
                    window.focus(&home);
                }
            })
    }
}

impl<E: InteractiveElement> FlFocusRoot for E {}

/// Focuses `root` in `window` and keeps it there when a control's focus goes away
/// (the dialog holding the focused button closed), so keys keep reaching the app.
/// Call once when the window opens, in place of focusing `root` directly.
pub fn fl_focus_home<T: 'static>(root: &FocusHandle, window: &mut Window, cx: &mut Context<T>) {
    window.focus(root);
    let home = root.clone();
    cx.on_focus_lost(window, move |_, window, _| window.focus(&home))
        .detach();
}

/// Whether a control inside `root`, not `root` itself, has keyboard focus.
pub fn fl_control_focused(root: &FocusHandle, window: &Window, cx: &App) -> bool {
    !root.is_focused(window) && root.contains_focused(window, cx)
}

/// Gives focus back to `root` if a control has it: for an app that has just made a
/// text field or a menu take the keys.
pub fn fl_focus_root_now(root: &FocusHandle, window: &mut Window, cx: &App) {
    if fl_control_focused(root, window, cx) {
        window.focus(root);
    }
}

/// Moves keyboard focus to the next control in Tab order (`forward`), or the
/// previous one, going round through the root.
pub fn fl_focus_step(forward: bool, window: &mut Window) {
    if forward {
        window.focus_next();
    } else {
        window.focus_prev();
    }
}

/// What Tab and Shift+Tab do: `Some(true)` steps forward, `Some(false)` back, `None`
/// for any other key (Ctrl+Tab and Alt+Tab included).
pub fn tab_direction(ks: &Keystroke) -> Option<bool> {
    let m = &ks.modifiers;
    (ks.key == "tab" && !m.control && !m.alt && !m.platform && !m.function).then_some(!m.shift)
}

/// Call first in the root's key handler (after anything that must see every key).
/// While a control has keyboard focus, Tab and Shift+Tab step to the next or previous
/// control and return `true`: the key is handled. Any other key gives focus back to
/// `root` and returns `false`, so the app handles it as usual. Enter and Space don't
/// get here: the focused control presses itself.
pub fn fl_route_control_key(
    root: &FocusHandle,
    ks: &Keystroke,
    window: &mut Window,
    cx: &App,
) -> bool {
    if !fl_control_focused(root, window, cx) {
        return false;
    }
    if let Some(forward) = tab_direction(ks) {
        fl_focus_step(forward, window);
        return true;
    }
    window.focus(root);
    false
}

/// What a text field is doing, for [`FlField::fl_field_edge`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FieldState {
    /// It takes the typing.
    pub focused: bool,
    /// Its text is wrong; say what is wrong beside it.
    pub error: bool,
    pub disabled: bool,
}

impl FieldState {
    pub fn focused(focused: bool) -> Self {
        Self {
            focused,
            ..Self::default()
        }
    }

    pub fn error(mut self, error: bool) -> Self {
        self.error = error;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The field's edge: `line2` at rest, `ink` while focused, `danger` while in
    /// error, focused or not. Focus is shown by the ring outside, never by the edge
    /// alone, so an error edge never reads as focus.
    pub fn edge(self, theme: &FilamentTheme) -> Hsla {
        if self.error && !self.disabled {
            theme.danger
        } else if self.focused && !self.disabled {
            theme.ink
        } else {
            theme.line2
        }
    }

    /// Whether the focus ring is drawn around the field.
    pub fn ring(self) -> bool {
        self.focused && !self.disabled
    }
}

/// The edge of a text field box.
pub trait FlField: ParentElement + Styled + Sized {
    /// A 1px edge for `state` ([`FieldState::edge`]), dashed while disabled, and while
    /// focused the `sig` ring [`FOCUS_RING_OFFSET`] outside it. A text field shows its
    /// ring whenever it takes the typing, clicked or tabbed to. Don't clip the box
    /// (`overflow_hidden`), or the ring goes too.
    fn fl_field_edge(self, state: FieldState, theme: &FilamentTheme) -> Self {
        let mut el = self.border_1().border_color(state.edge(theme));
        if state.disabled {
            el = el.border_dashed();
        }
        if state.ring() {
            el.child(fl_focus_ring_box(theme))
        } else {
            el
        }
    }
}

impl<E: ParentElement + Styled> FlField for E {}

/// A focus ring around the 1px-edged box it is a child of. Absolute insets count
/// from inside the parent's border, so the ring sits one border further out.
pub fn fl_focus_ring_box(theme: &FilamentTheme) -> Div {
    let out = px(-(FOCUS_RING_OFFSET + FOCUS_RING_WIDTH + 1.0));
    div()
        .absolute()
        .top(out)
        .left(out)
        .right(out)
        .bottom(out)
        .border_1()
        .border_color(theme.sig)
}

/// The 8px `danger` square that marks a field or row in error, beside the message
/// that says what is wrong (state never depends on colour alone).
pub fn fl_error_mark(theme: &FilamentTheme) -> Div {
    div()
        .flex_shrink_0()
        .w(px(MARK))
        .h(px(MARK))
        .bg(theme.danger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::FilamentTheme;
    use gpui::Modifiers;

    fn key(key: &str, modifiers: Modifiers) -> Keystroke {
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: None,
        }
    }

    #[test]
    fn disabled_and_inert_controls_stay_out_of_tab_order() {
        let live = KeyboardReach::of(false, false);
        assert!(live.tab_stop && live.presses && live.ring);
        for (disabled, inert) in [(true, false), (false, true), (true, true)] {
            let reach = KeyboardReach::of(disabled, inert);
            assert!(!reach.tab_stop, "{disabled} {inert}");
            assert!(!reach.presses, "{disabled} {inert}");
            assert!(!reach.ring, "{disabled} {inert}");
        }
    }

    #[test]
    fn inert_scopes_nest_and_close() {
        assert!(!building_inert());
        {
            let _off = fl_inert_scope(false);
            assert!(!building_inert());
            let _outer = fl_inert_scope(true);
            {
                let _inner = fl_inert_scope(true);
                assert!(building_inert());
            }
            assert!(building_inert());
        }
        assert!(!building_inert());
    }

    #[test]
    fn tab_steps_and_shift_tab_steps_back() {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(tab_direction(&key("tab", Modifiers::default())), Some(true));
        assert_eq!(tab_direction(&key("tab", shift)), Some(false));
        // Ctrl+Tab switches documents in Edit; it is not focus navigation.
        assert_eq!(tab_direction(&key("tab", ctrl)), None);
        assert_eq!(tab_direction(&key("j", Modifiers::default())), None);
    }

    #[test]
    fn only_bare_enter_and_space_press_a_control() {
        assert!(is_press_key(&key("enter", Modifiers::default())));
        assert!(is_press_key(&key("space", Modifiers::default())));
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert!(!is_press_key(&key("enter", ctrl)));
        assert!(!is_press_key(&key("e", Modifiers::default())));
    }

    #[test]
    fn an_error_edge_never_looks_like_focus() {
        for theme in [FilamentTheme::dark(), FilamentTheme::light()] {
            let rest = FieldState::default();
            let focused = FieldState::focused(true);
            let error = FieldState::default().error(true);
            let both = FieldState::focused(true).error(true);
            assert_eq!(rest.edge(&theme), theme.line2);
            assert!(!rest.ring() && !error.ring());
            // Focus is the ring outside; the edge turns ink, never the accent.
            assert!(focused.ring());
            assert_eq!(focused.edge(&theme), theme.ink);
            assert_ne!(focused.edge(&theme), theme.sig);
            // An error keeps its edge while focused, and the ring sits outside it.
            assert_eq!(error.edge(&theme), theme.danger);
            assert_eq!(both.edge(&theme), theme.danger);
            assert!(both.ring());
            let disabled = FieldState::focused(true).disabled(true);
            assert!(!disabled.ring());
            assert_eq!(disabled.edge(&theme), theme.line2);
        }
    }
}
