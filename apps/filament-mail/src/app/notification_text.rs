//! The Notification text setting: how much of a message a desktop notification
//! shows (`crate::new_mail::NotificationText`), for shared screens and lock screens.

use super::*;
use crate::new_mail::NotificationText;

impl MailApp {
    /// The setting's buttons: the full preview, sender and subject, or hidden.
    pub(super) fn render_notification_text_setting(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = NotificationText::from_config_str(&self.config.notification_text);
        let mut buttons = div().flex().flex_row().flex_wrap().gap(px(6.0));
        for mode in NotificationText::ALL {
            buttons = buttons.child(
                fl_button(
                    SharedString::from(format!("set-notification-text-{}", mode.as_config_str())),
                    mode.label(),
                    None,
                    if mode == current {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    theme,
                )
                .h(theme.target(32.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.config.notification_text = mode.as_config_str().to_string();
                    this.background_settings_changed(false, cx);
                })),
            );
        }
        buttons.into_any_element()
    }
}
