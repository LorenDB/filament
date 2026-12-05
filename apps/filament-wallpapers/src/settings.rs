//! The Settings dialog: how the window looks. What a wallpaper looks like is
//! the panel's.

use crate::app::WallpapersApp;
use filament_ui::{
    FilamentTheme, canonical_key, fl_kbd, fl_panel, fl_setting_row, fl_theme_choice,
};
use gpui::{AnyElement, Context, FontWeight, Keystroke, MouseButton, Window, div, prelude::*, px};

impl WallpapersApp {
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = true;
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        cx.notify();
    }

    /// Keys while the dialog is open: Tab and Shift+Tab step through its buttons,
    /// Escape (or Ctrl+, again) closes it, and nothing reaches the panel.
    pub fn settings_key(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(forward) = filament_ui::tab_direction(ks) {
            filament_ui::fl_focus_step(forward, window);
            return;
        }
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        match (ctrl, canonical_key(&ks.key).as_str()) {
            (false, "escape") | (true, ",") => self.close_settings(cx),
            (true, "q" | "w") => self.close(window),
            _ => {}
        }
    }

    pub fn render_settings(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let weak = cx.entity().downgrade();
        let theme_choice = fl_theme_choice(self.theme_pref(), theme, move |pref, window, cx| {
            let _ = weak.update(cx, |this, cx| this.set_theme_preference(pref, window, cx));
        });

        let card = fl_panel(theme, true, true)
            .w(px(520.0))
            .max_w_full()
            .p(px(20.0))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .pb(px(6.0))
                    .text_size(theme.sz(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child("Settings"),
            )
            .child(fl_setting_row(
                "Theme",
                "System follows the desktop.",
                theme_choice,
                theme,
            ))
            .child(
                div()
                    .pt(px(10.0))
                    .flex()
                    .flex_row()
                    .justify_end()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(theme.sz(11.0))
                    .text_color(theme.mute)
                    .child(fl_kbd("Esc", theme))
                    .child("close"),
            );

        div()
            .id("settings-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.scrim)
            .flex()
            .flex_col()
            .items_center()
            .pt(px(96.0))
            .px(px(16.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_settings(cx)),
            )
            .child(card)
            .into_any_element()
    }
}
