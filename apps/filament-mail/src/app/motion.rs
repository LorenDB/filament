//! The Motion setting: follow the desktop's reduced-motion preference, or
//! always hold things still, or always animate (`filament_ui::motion`). Under
//! reduced motion the empty-state field holds a still frame, spinners stop, and
//! the phone drawer, the reader's slide and swiped rows jump to where they end.

use super::*;
use filament_ui::MotionPreference;
use gpui::App;

/// Hands the config's `motion` to `filament_ui`, which redraws the windows if
/// that changes whether motion is reduced.
pub(super) fn apply_motion_setting(motion: &str, cx: &mut App) {
    filament_ui::set_motion_preference(MotionPreference::from_config_str(motion), cx);
}

impl MailApp {
    /// The Motion setting's buttons: System, Reduced, Full.
    pub(super) fn render_motion_setting(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = MotionPreference::from_config_str(&self.config.motion);
        let mut buttons = div().flex().flex_row().gap(px(6.0));
        for preference in MotionPreference::ALL {
            buttons = buttons.child(
                fl_button(
                    SharedString::from(format!("set-motion-{}", preference.as_config_str())),
                    preference.label(),
                    None,
                    if preference == current {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    theme,
                )
                .h(theme.target(32.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.config.motion = preference.as_config_str().to_string();
                    let _ = this.config.save();
                    apply_motion_setting(&this.config.motion, cx);
                    cx.notify();
                })),
            );
        }
        buttons.into_any_element()
    }
}
