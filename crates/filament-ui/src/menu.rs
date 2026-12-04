//! Filament `Menu`: a `surf` panel with a `line2` edge holding 36px action rows (44px
//! for touch, with [`fl_menu_with_row_height`] or a touch theme).
//!
//! The highlighted row (pointer or keyboard) gets `surf2` plus a 1px `ink` inset, per the
//! Menu spec, and a pressed row a step more. `danger` rows are `sig`, the only colour in
//! the menu; `disabled` rows stay visible in `mute` but are inert; separators are 1px
//! `line` rules. A touch theme ([`FilamentTheme::touch`]) leaves out keyboard shortcuts.
//!
//! The component is stateless: the owner keeps the item list and the highlighted index,
//! feeds keyboard input through [`menu_step`] / [`menu_first_selectable`] /
//! [`menu_last_selectable`], and reacts to the `on_select` / `on_highlight` callbacks.

use crate::tokens::{CONTROL_MD, FilamentTheme, SPACE_4, SPACE_8, SPACE_12, SPACE_16, TextStep};
use gpui::{App, Div, ElementId, FontWeight, SharedString, Stateful, Window, div, prelude::*, px};
use std::rc::Rc;

/// Minimum menu width, from the Menu spec.
pub const MENU_MIN_WIDTH: f32 = 200.0;
/// Row height for menus used by touch, where a 36px row is too small to hit.
pub const MENU_TOUCH_ROW_HEIGHT: f32 = 44.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub label: SharedString,
    pub kbd: Option<SharedString>,
    pub disabled: bool,
    pub danger: bool,
    pub separator: bool,
}

impl MenuItem {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            kbd: None,
            disabled: false,
            danger: false,
            separator: false,
        }
    }

    pub fn separator() -> Self {
        Self {
            label: SharedString::default(),
            kbd: None,
            disabled: true,
            danger: false,
            separator: true,
        }
    }

    /// Keyboard shortcut shown at the row's right edge.
    pub fn kbd(mut self, hint: impl Into<SharedString>) -> Self {
        self.kbd = Some(hint.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Destructive action (delete, revoke): drawn in `danger` red.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Whether the row can be highlighted and chosen.
    pub fn is_selectable(&self) -> bool {
        !self.separator && !self.disabled
    }
}

pub fn menu_first_selectable(items: &[MenuItem]) -> Option<usize> {
    items.iter().position(MenuItem::is_selectable)
}

pub fn menu_last_selectable(items: &[MenuItem]) -> Option<usize> {
    items.iter().rposition(MenuItem::is_selectable)
}

/// Moves a highlight `delta` selectable rows (usually ±1), skipping separators and disabled
/// rows and wrapping at either end. With nothing highlighted, moving down lands on the first
/// selectable row and moving up on the last.
pub fn menu_step(items: &[MenuItem], current: Option<usize>, delta: isize) -> Option<usize> {
    let selectable: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| it.is_selectable())
        .map(|(i, _)| i)
        .collect();
    if selectable.is_empty() {
        return None;
    }
    let n = selectable.len() as isize;
    let pos = match current.and_then(|c| selectable.iter().position(|&i| i == c)) {
        Some(p) => (p as isize + delta).rem_euclid(n),
        None if delta >= 0 => (delta - 1).clamp(0, n - 1),
        None => (n + delta).clamp(0, n - 1),
    };
    Some(selectable[pos as usize])
}

/// Renders a menu panel. `on_select` fires with the row index when a selectable row is
/// clicked; `on_highlight` fires with `Some(index)` when the pointer enters a selectable row
/// and `None` when it leaves the highlighted one. Mouse-downs inside the panel do not
/// propagate, so an owner's outside-click layer behind it is not triggered.
pub fn fl_menu(
    id: impl Into<ElementId>,
    items: &[MenuItem],
    highlighted: Option<usize>,
    theme: &FilamentTheme,
    on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
    on_highlight: impl Fn(&Option<usize>, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    fl_menu_with_row_height(
        id,
        items,
        highlighted,
        CONTROL_MD,
        theme,
        on_select,
        on_highlight,
    )
}

/// [`fl_menu`] with rows `row_height` tall (before zoom) instead of 36px: a touch
/// layout uses [`MENU_TOUCH_ROW_HEIGHT`], so every row is a comfortable target (a
/// touch theme never has rows shorter than that).
pub fn fl_menu_with_row_height(
    id: impl Into<ElementId>,
    items: &[MenuItem],
    highlighted: Option<usize>,
    row_height: f32,
    theme: &FilamentTheme,
    on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
    on_highlight: impl Fn(&Option<usize>, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_select = Rc::new(on_select);
    let on_highlight = Rc::new(on_highlight);
    let row_height = if theme.touch {
        row_height.max(MENU_TOUCH_ROW_HEIGHT)
    } else {
        row_height
    };

    let mut panel = div()
        .id(id)
        .min_w(theme.sp(MENU_MIN_WIDTH))
        .p(px(SPACE_4))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .bg(theme.surf)
        .border_1()
        // Overlays have no shadow: a `line2` edge sets the menu off what it covers.
        .border_color(theme.line2)
        .occlude()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation());

    for (idx, item) in items.iter().enumerate() {
        if item.separator {
            panel = panel.child(
                div()
                    .my(px(SPACE_4))
                    .mx(px(SPACE_8))
                    .h(px(1.0))
                    .bg(theme.line.opacity(0.6)),
            );
            continue;
        }

        let is_highlighted = highlighted == Some(idx) && item.is_selectable();
        let fg = if item.disabled {
            theme.mute
        } else if item.danger {
            theme.danger
        } else {
            theme.ink
        };

        let pressed_bg = if item.danger {
            theme.danger.opacity(0.2)
        } else {
            theme.pressed
        };
        let mut row = div()
            .id(("menu-item", idx))
            .h(theme.sp(row_height))
            .px(px(SPACE_12))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(SPACE_16))
            .text_size(theme.sz(14.0))
            .line_height(theme.sz(20.0))
            .font_weight(FontWeight::NORMAL)
            .text_color(fg)
            .whitespace_nowrap()
            .when(is_highlighted, |row| {
                row.bg(if item.danger {
                    theme.danger.opacity(0.12)
                } else {
                    theme.hover
                })
            })
            .child(item.label.clone());

        // Fingers have no keyboard to press them with.
        if let Some(kbd) = item.kbd.as_ref().filter(|_| !theme.touch) {
            row = row.child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .border_1()
                    .border_color(theme.line)
                    .text_color(theme.mute)
                    .text_size(theme.text(TextStep::Value))
                    .line_height(theme.sz(14.0))
                    .child(kbd.clone()),
            );
        }

        if item.is_selectable() {
            let select = on_select.clone();
            let highlight = on_highlight.clone();
            row = row
                .cursor_pointer()
                .active(move |s| s.bg(pressed_bg))
                .on_hover(move |hovered, window, cx| {
                    if *hovered {
                        highlight(&Some(idx), window, cx);
                    } else if is_highlighted {
                        highlight(&None, window, cx);
                    }
                })
                .on_click(move |_, window, cx| select(&idx, window, cx));
        } else {
            row = row.cursor(gpui::CursorStyle::OperationNotAllowed);
        }

        panel = panel.child(row);
    }

    panel
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<MenuItem> {
        vec![
            MenuItem::new("Open"),
            MenuItem::separator(),
            MenuItem::new("Archive").disabled(true),
            MenuItem::new("Flag").kbd("S"),
            MenuItem::separator(),
            MenuItem::new("Delete").danger(),
        ]
    }

    #[test]
    fn selectable_rows_skip_separators_and_disabled() {
        let items = sample();
        assert!(items[0].is_selectable());
        assert!(!items[1].is_selectable());
        assert!(!items[2].is_selectable());
        assert!(items[5].is_selectable());
        assert!(items[5].danger);
        assert_eq!(items[3].kbd.as_ref().map(|k| k.as_ref()), Some("S"));
        assert_eq!(menu_first_selectable(&items), Some(0));
        assert_eq!(menu_last_selectable(&items), Some(5));
    }

    #[test]
    fn step_moves_over_selectable_rows_and_wraps() {
        let items = sample();
        assert_eq!(menu_step(&items, Some(0), 1), Some(3));
        assert_eq!(menu_step(&items, Some(3), 1), Some(5));
        assert_eq!(menu_step(&items, Some(5), 1), Some(0));
        assert_eq!(menu_step(&items, Some(0), -1), Some(5));
        assert_eq!(menu_step(&items, Some(3), -1), Some(0));
    }

    #[test]
    fn step_without_highlight_starts_at_an_end() {
        let items = sample();
        assert_eq!(menu_step(&items, None, 1), Some(0));
        assert_eq!(menu_step(&items, None, -1), Some(5));
        // A stale index pointing at a non-selectable row behaves like no highlight.
        assert_eq!(menu_step(&items, Some(2), 1), Some(0));
    }

    #[test]
    fn step_with_nothing_selectable_is_none() {
        let items = vec![MenuItem::separator(), MenuItem::new("Off").disabled(true)];
        assert_eq!(menu_step(&items, None, 1), None);
        assert_eq!(menu_first_selectable(&items), None);
        assert_eq!(menu_last_selectable(&items), None);
    }
}
