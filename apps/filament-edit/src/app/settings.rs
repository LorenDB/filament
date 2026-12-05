//! The Settings dialog: the theme, text size, spell check and whether the last
//! session reopens. Each choice is saved at once, like the palette's commands.

use super::EditApp;
use filament_ui::{
    ButtonVariant, FilamentTheme, FlControl, MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT, ZOOM_STEP_PERCENT,
    canonical_key, fl_button, fl_divider_h, fl_kbd, fl_panel, fl_setting_row, fl_theme_choice,
};
use gpui::{
    AnyElement, Context, FontWeight, Keystroke, MouseButton, SharedString, Window, div, prelude::*,
    px,
};

impl EditApp {
    pub(super) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.context_menu = None;
        self.settings_open = true;
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        cx.notify();
    }

    /// Keys while the dialog is open: Tab and Shift+Tab step through its buttons,
    /// Escape (or Ctrl+, again) closes it, and nothing reaches the document.
    pub(super) fn settings_key(
        &mut self,
        ks: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(forward) = filament_ui::tab_direction(ks) {
            filament_ui::fl_focus_step(forward, window);
            return;
        }
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        match (ctrl, canonical_key(&ks.key).as_str()) {
            (false, "escape") | (true, ",") => self.close_settings(cx),
            _ => {}
        }
    }

    pub(super) fn render_settings(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let weak = cx.entity().downgrade();
        let theme_choice = fl_theme_choice(self.theme_pref, theme, move |pref, _, cx| {
            let _ = weak.update(cx, |this, cx| this.set_theme_preference(pref, cx));
        });

        let zoom = self.zoom_percent;
        let step = ZOOM_STEP_PERCENT as i16;
        let zoom_buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(
                fl_button("set-zoom-out", "−", None, ButtonVariant::Secondary, theme)
                    .w(px(36.0))
                    .fl_disabled(zoom <= MIN_ZOOM_PERCENT)
                    .on_click(cx.listener(move |this, _, _, cx| this.adjust_zoom(-step, cx))),
            )
            .child(
                fl_button(
                    "set-zoom-reset",
                    SharedString::from(format!("{zoom}%")),
                    None,
                    ButtonVariant::Ghost,
                    theme,
                )
                .min_w(px(64.0))
                .on_click(cx.listener(|this, _, _, cx| this.reset_zoom(cx))),
            )
            .child(
                fl_button("set-zoom-in", "+", None, ButtonVariant::Secondary, theme)
                    .w(px(36.0))
                    .fl_disabled(zoom >= MAX_ZOOM_PERCENT)
                    .on_click(cx.listener(move |this, _, _, cx| this.adjust_zoom(step, cx))),
            );

        let spell = self.config.spell_check;
        let restore = self.config.restore_session;

        let card = fl_panel(theme, true, true)
            .w(px(560.0))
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
            .child(fl_divider_h(theme))
            .child(fl_setting_row(
                "Text size",
                "Ctrl+Plus and Ctrl+Minus change it as you write.",
                zoom_buttons,
                theme,
            ))
            .child(fl_divider_h(theme))
            .child(fl_setting_row(
                "Spell check",
                "Underline misspelled words, with the system's Hunspell dictionaries.",
                switch("set-spell-check", spell, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_spell_check(cx))),
                theme,
            ))
            .child(fl_divider_h(theme))
            .child(fl_setting_row(
                "Reopen last session",
                "Started without files, open the documents and folders from last time.",
                switch("set-restore-session", restore, theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.config.restore_session = !this.config.restore_session;
                        this.persist_config();
                        cx.notify();
                    },
                )),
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

/// An On/Off button, as in the other apps' settings.
fn switch(id: &'static str, on: bool, theme: &FilamentTheme) -> gpui::Stateful<gpui::Div> {
    fl_button(
        id,
        if on { "On" } else { "Off" },
        None,
        ButtonVariant::Secondary,
        theme,
    )
    .min_w(px(64.0))
}
