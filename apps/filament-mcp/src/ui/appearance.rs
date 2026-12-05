//! The Appearance page: how this window looks. It changes nothing agents can
//! reach.

use super::{McpApp, Page, rail_entry, section, section_label};
use filament_ui::{FilamentTheme, fl_setting_row, fl_theme_choice, fl_yscroll_overlay};
use gpui::{AnyElement, Context, Div, FontWeight, div, prelude::*, px};

impl McpApp {
    pub(super) fn show_appearance(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Appearance {
            self.page = Page::Appearance;
            cx.notify();
        }
    }

    /// The rail's "Appearance" entry, under its label.
    pub(super) fn render_appearance_rail(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        // No status to show: an empty mark keeps the label in line with the others.
        let mark = div().flex_shrink_0().w(px(filament_ui::MARK));
        div()
            .flex()
            .flex_col()
            .child(section_label("WINDOW", theme).px(px(14.0)).pt(px(12.0)))
            .child(
                rail_entry(
                    "rail-appearance",
                    self.page == Page::Appearance,
                    mark,
                    "Appearance",
                    self.theme_pref.label(),
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.show_appearance(cx))),
            )
    }

    pub(super) fn render_appearance_page(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(theme.sz(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child("Appearance"),
            )
            .child(
                div()
                    .text_size(theme.sz(13.0))
                    .line_height(theme.sz(19.0))
                    .text_color(theme.mute)
                    .child("How this window looks. Nothing here changes what agents can reach."),
            );

        let weak = cx.entity().downgrade();
        let choice = fl_theme_choice(self.theme_pref, theme, move |pref, window, cx| {
            let _ = weak.update(cx, |this, cx| this.set_theme_preference(pref, window, cx));
        });
        let theme_row = fl_setting_row("Theme", "System follows the desktop.", choice, theme);

        let page = div()
            .id("appearance-page")
            .flex()
            .flex_col()
            .gap(px(26.0))
            .px(px(32.0))
            .pt(px(28.0))
            .pb(px(40.0))
            .child(header)
            .child(section("WINDOW", theme, theme_row.into_any_element()));

        fl_yscroll_overlay(&self.page_scroll, theme, "appearance-sb", page)
            .flex_1()
            .into_any_element()
    }
}
