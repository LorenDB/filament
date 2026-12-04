//! Reduced motion: whether decorative animation should stop. The desktop's
//! preference comes from the XDG settings portal, at startup and whenever it
//! changes ([`watch_desktop_motion`]); an app's own setting can override it
//! ([`MotionPreference`], [`set_motion_preference`]).
//!
//! When motion is reduced ([`reduced_motion`]) the Braille dot field holds a
//! still frame (it still lights under the pointer, without fading or a trail),
//! spinners hold their first frame, and apps make their transitions (drawers,
//! slides, a swiped row springing back) jump to where they end. Touch-scroll
//! momentum in patched GPUI keeps going: it is the content following the
//! finger that threw it, not decoration.

use gpui::{App, Global};

/// An app's motion setting: follow the desktop, or always reduce or always
/// animate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MotionPreference {
    #[default]
    System,
    Reduced,
    Full,
}

impl MotionPreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Reduced, Self::Full];

    /// `reduced` or `full`; anything else (a missing or unknown value) follows
    /// the system.
    pub fn from_config_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("reduced") {
            Self::Reduced
        } else if s.eq_ignore_ascii_case("full") {
            Self::Full
        } else {
            Self::System
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Reduced => "reduced",
            Self::Full => "full",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Reduced => "Reduced",
            Self::Full => "Full",
        }
    }

    /// Whether motion is reduced, given whether the desktop asks for it.
    pub fn resolve(self, desktop_reduced: bool) -> bool {
        match self {
            Self::System => desktop_reduced,
            Self::Reduced => true,
            Self::Full => false,
        }
    }
}

/// A desktop setting that can ask for less motion, as the settings portal
/// names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopMotionKey {
    /// The portal's own `reduced-motion` (newer portals): 1 asks for reduced
    /// motion, 0 has no preference.
    Freedesktop,
    /// GNOME's `enable-animations`: false turns animations off.
    Gnome,
    /// KDE's `AnimationDurationFactor` (System Settings' animation speed): 0
    /// turns animations off. KDE's portal sends it as text.
    Kde,
}

impl DesktopMotionKey {
    pub const ALL: [Self; 3] = [Self::Freedesktop, Self::Gnome, Self::Kde];

    pub fn namespace(self) -> &'static str {
        match self {
            Self::Freedesktop => "org.freedesktop.appearance",
            Self::Gnome => "org.gnome.desktop.interface",
            Self::Kde => "org.kde.kdeglobals.KDE",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Freedesktop => "reduced-motion",
            Self::Gnome => "enable-animations",
            Self::Kde => "AnimationDurationFactor",
        }
    }

    /// The key a portal setting is, if it is one of these.
    pub fn find(namespace: &str, key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|k| k.namespace() == namespace && k.key() == key)
    }

    /// Whether `value` asks for reduced motion; `None` if it is not a value
    /// this key takes.
    pub fn reduces(self, value: &PortalValue) -> Option<bool> {
        match (self, value) {
            (Self::Freedesktop, PortalValue::Number(n)) => Some(*n == 1.0),
            (Self::Gnome, PortalValue::Bool(enabled)) => Some(!enabled),
            (Self::Kde, PortalValue::Number(factor)) => Some(*factor <= 0.0),
            (Self::Kde, PortalValue::Text(factor)) => {
                factor.trim().parse::<f64>().ok().map(|f| f <= 0.0)
            }
            _ => None,
        }
    }
}

/// A portal setting's value, reduced to the kinds these keys take.
#[derive(Debug, Clone, PartialEq)]
pub enum PortalValue {
    Bool(bool),
    Number(f64),
    Text(String),
}

/// What the desktop asks for, key by key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DesktopMotion {
    reduces: [Option<bool>; 3],
}

impl DesktopMotion {
    /// Records `key`'s value (one it cannot read leaves the key as it was).
    /// Returns whether [`DesktopMotion::reduced`] changed.
    pub fn set(&mut self, key: DesktopMotionKey, value: &PortalValue) -> bool {
        let before = self.reduced();
        if let Some(reduces) = key.reduces(value) {
            let slot = DesktopMotionKey::ALL.iter().position(|k| *k == key);
            if let Some(slot) = slot {
                self.reduces[slot] = Some(reduces);
            }
        }
        self.reduced() != before
    }

    /// Whether any of the desktop's settings asks for reduced motion. No
    /// desktop asks by default, and Plasma copies its own setting into GNOME's
    /// key for GTK apps, so whichever one asks is the person's choice.
    pub fn reduced(&self) -> bool {
        self.reduces.contains(&Some(true))
    }
}

#[derive(Default)]
struct Motion {
    preference: MotionPreference,
    desktop: DesktopMotion,
    watching: bool,
}

impl Global for Motion {}

/// Whether animations should jump to their end: the app's setting, or the
/// desktop's preference when the app follows the system. False until the app
/// calls [`watch_desktop_motion`] or [`set_motion_preference`].
pub fn reduced_motion(cx: &App) -> bool {
    cx.try_global::<Motion>()
        .is_some_and(|m| m.preference.resolve(m.desktop.reduced()))
}

/// Sets the app's motion setting; windows redraw if that changes whether
/// motion is reduced.
pub fn set_motion_preference(preference: MotionPreference, cx: &mut App) {
    update_motion(cx, |m| m.preference = preference);
}

fn update_motion(cx: &mut App, change: impl FnOnce(&mut Motion)) {
    let before = reduced_motion(cx);
    change(cx.default_global::<Motion>());
    if reduced_motion(cx) != before {
        cx.refresh_windows();
    }
}

/// Reads the desktop's motion preference from the settings portal and follows
/// its changes for as long as the app runs. Call once at startup; later calls
/// do nothing. Without a portal, or off Linux, motion follows the app's
/// setting alone.
pub fn watch_desktop_motion(cx: &mut App) {
    let motion = cx.default_global::<Motion>();
    if std::mem::replace(&mut motion.watching, true) {
        return;
    }
    #[cfg(target_os = "linux")]
    portal::watch(cx);
}

#[cfg(target_os = "linux")]
mod portal {
    use super::{DesktopMotion, DesktopMotionKey, PortalValue, update_motion};
    use ashpd::desktop::settings::Settings;
    use ashpd::zvariant::{OwnedValue, Value};
    use futures::StreamExt;
    use gpui::App;

    /// `value` as one of the kinds the motion keys take. The portal's `Read`
    /// wraps the value in a second variant, so this looks through variants.
    fn portal_value(value: &Value<'_>) -> Option<PortalValue> {
        Some(match value {
            Value::Bool(b) => PortalValue::Bool(*b),
            Value::U8(n) => PortalValue::Number(f64::from(*n)),
            Value::I16(n) => PortalValue::Number(f64::from(*n)),
            Value::U16(n) => PortalValue::Number(f64::from(*n)),
            Value::I32(n) => PortalValue::Number(f64::from(*n)),
            Value::U32(n) => PortalValue::Number(f64::from(*n)),
            Value::I64(n) => PortalValue::Number(*n as f64),
            Value::U64(n) => PortalValue::Number(*n as f64),
            Value::F64(n) => PortalValue::Number(*n),
            Value::Str(s) => PortalValue::Text(s.to_string()),
            Value::Value(inner) => return portal_value(inner),
            _ => return None,
        })
    }

    pub(super) fn watch(cx: &mut App) {
        cx.spawn(async move |cx| {
            let Ok(settings) = Settings::new().await else {
                return;
            };
            let mut desktop = DesktopMotion::default();
            for key in DesktopMotionKey::ALL {
                // A key the desktop does not have is an error; it asks for nothing.
                let read: Result<OwnedValue, _> =
                    settings.call("Read", &(key.namespace(), key.key())).await;
                if let Some(value) = read.ok().as_deref().and_then(portal_value) {
                    desktop.set(key, &value);
                }
            }
            let apply = |desktop: DesktopMotion, cx: &mut App| {
                update_motion(cx, |m| m.desktop = desktop);
            };
            if cx.update(|cx| apply(desktop, cx)).is_err() {
                return;
            }
            let Ok(mut changes) = settings.receive_setting_changed().await else {
                return;
            };
            while let Some(setting) = changes.next().await {
                let Some(key) = DesktopMotionKey::find(setting.namespace(), setting.key()) else {
                    continue;
                };
                let Some(value) = portal_value(setting.value()) else {
                    continue;
                };
                if desktop.set(key, &value) && cx.update(|cx| apply(desktop, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn portal_values_are_read_through_variants() {
            assert_eq!(
                portal_value(&Value::from(false)),
                Some(PortalValue::Bool(false))
            );
            assert_eq!(
                portal_value(&Value::from(1u32)),
                Some(PortalValue::Number(1.0))
            );
            assert_eq!(
                portal_value(&Value::from(0.5f64)),
                Some(PortalValue::Number(0.5))
            );
            // The deprecated `Read` sends a variant inside a variant.
            let wrapped = Value::Value(Box::new(Value::from("0")));
            assert_eq!(
                portal_value(&wrapped),
                Some(PortalValue::Text("0".to_string()))
            );
            assert_eq!(portal_value(&Value::from((1.0f64, 0.5f64))), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_setting_overrides_the_desktop() {
        for desktop in [false, true] {
            assert_eq!(MotionPreference::System.resolve(desktop), desktop);
            assert!(MotionPreference::Reduced.resolve(desktop));
            assert!(!MotionPreference::Full.resolve(desktop));
        }
    }

    #[test]
    fn motion_preference_round_trips_through_the_config() {
        for pref in MotionPreference::ALL {
            assert_eq!(
                MotionPreference::from_config_str(pref.as_config_str()),
                pref
            );
        }
        assert_eq!(
            MotionPreference::from_config_str("REDUCED"),
            MotionPreference::Reduced
        );
        // An old config without the key, or a value from a newer one, follows the system.
        assert_eq!(
            MotionPreference::from_config_str(""),
            MotionPreference::System
        );
        assert_eq!(
            MotionPreference::from_config_str("gentle"),
            MotionPreference::System
        );
        assert_eq!(MotionPreference::default(), MotionPreference::System);
    }

    #[test]
    fn gnome_and_kde_settings_are_parsed() {
        use DesktopMotionKey::*;
        use PortalValue::*;
        assert_eq!(Gnome.reduces(&Bool(false)), Some(true));
        assert_eq!(Gnome.reduces(&Bool(true)), Some(false));
        assert_eq!(Gnome.reduces(&Text("false".into())), None);

        // Plasma's portal sends kdeglobals entries as text.
        assert_eq!(Kde.reduces(&Text("0".into())), Some(true));
        assert_eq!(Kde.reduces(&Text(" 0.0 ".into())), Some(true));
        assert_eq!(Kde.reduces(&Text("0.5".into())), Some(false));
        assert_eq!(Kde.reduces(&Text("1".into())), Some(false));
        assert_eq!(Kde.reduces(&Text("".into())), None);
        assert_eq!(Kde.reduces(&Number(0.0)), Some(true));
        assert_eq!(Kde.reduces(&Number(2.0)), Some(false));

        assert_eq!(Freedesktop.reduces(&Number(1.0)), Some(true));
        assert_eq!(Freedesktop.reduces(&Number(0.0)), Some(false));
        assert_eq!(Freedesktop.reduces(&Bool(true)), None);

        assert_eq!(
            DesktopMotionKey::find("org.kde.kdeglobals.KDE", "AnimationDurationFactor"),
            Some(Kde)
        );
        assert_eq!(
            DesktopMotionKey::find("org.gnome.desktop.interface", "enable-animations"),
            Some(Gnome)
        );
        assert_eq!(
            DesktopMotionKey::find("org.freedesktop.appearance", "reduced-motion"),
            Some(Freedesktop)
        );
        assert_eq!(
            DesktopMotionKey::find("org.freedesktop.appearance", "color-scheme"),
            None
        );
    }

    #[test]
    fn any_desktop_key_that_asks_reduces_motion() {
        use DesktopMotionKey::*;
        use PortalValue::*;
        let mut desktop = DesktopMotion::default();
        assert!(!desktop.reduced());
        assert!(!desktop.set(Gnome, &Bool(true)));
        assert!(!desktop.set(Kde, &Text("1".into())));
        assert!(!desktop.reduced());

        assert!(desktop.set(Kde, &Text("0".into())));
        assert!(desktop.reduced());
        // GNOME's key still has animations on; KDE's asking is enough.
        assert!(!desktop.set(Gnome, &Bool(true)));
        assert!(desktop.reduced());
        // A value the key cannot take leaves it as it was.
        assert!(!desktop.set(Kde, &Bool(false)));
        assert!(desktop.reduced());

        assert!(desktop.set(Kde, &Text("1".into())));
        assert!(!desktop.reduced());
    }
}
