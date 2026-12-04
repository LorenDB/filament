//! The Inbox's unread count on the app's launcher icon (taskbar, dock, panel).
//!
//! Desktops that show counts on launcher icons (KDE Plasma's task manager and
//! icon-only task manager, Unity-style docks, Dash to Dock, and others) listen for
//! the `com.canonical.Unity.LauncherEntry` `Update` signal, which carries the
//! launcher's `application://<desktop file>` URI and a `count` with a
//! `count-visible` flag. It is a broadcast: nothing has to own a bus name for it.
//!
//! Emitting runs on its own thread, fed through a channel, so a burst of changes
//! sends only the latest count and the UI thread never waits on the bus.

use super::APP_ID;
use std::collections::HashMap;
use zbus::blocking::Connection;
use zbus::zvariant::Value;

const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
/// Receivers match the interface and member, not the object path.
const PATH: &str = "/com/canonical/unity/launcherentry/1";

/// The launcher entry this app's desktop file makes (`dev.lorendb.FilamentMail.desktop`,
/// in a Flatpak as well).
fn app_uri() -> String {
    format!("application://{APP_ID}.desktop")
}

/// What to tell the launcher about `count`: it is hidden when there is nothing unread.
fn properties(count: usize) -> HashMap<&'static str, Value<'static>> {
    HashMap::from([
        ("count", Value::I64(count as i64)),
        ("count-visible", Value::Bool(count > 0)),
    ])
}

/// The `Update` signal for `count`: a broadcast, with no destination.
fn update_signal(count: usize) -> zbus::Result<zbus::Message> {
    zbus::Message::signal(PATH, INTERFACE, "Update")?.build(&(app_uri(), properties(count)))
}

fn emit(bus: &Connection, count: usize) -> zbus::Result<()> {
    bus.send(&update_signal(count)?)
}

/// Hides the badge, on this thread: for the moment the app ends.
pub fn clear(bus: &Connection) {
    let _ = emit(bus, 0);
}

/// Sends the count to the launcher.
pub struct Badge {
    counts: flume::Sender<usize>,
}

impl Badge {
    /// Starts the thread that emits on `bus`.
    pub fn start(bus: Connection) -> Self {
        let (counts, rx) = flume::unbounded::<usize>();
        let spawned = std::thread::Builder::new()
            .name("filament-badge".into())
            .spawn(move || {
                while let Ok(mut count) = rx.recv() {
                    // Only the newest count matters.
                    while let Ok(newer) = rx.try_recv() {
                        count = newer;
                    }
                    if let Err(err) = emit(&bus, count) {
                        eprintln!("Filament Mail: could not update the launcher badge: {err}");
                    }
                }
            });
        if let Err(err) = spawned {
            eprintln!("Filament Mail: could not start the launcher badge: {err}");
        }
        Self { counts }
    }

    /// Shows `count` on the icon; zero hides the badge.
    pub fn set(&self, count: usize) {
        let _ = self.counts.send(count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::message::Type;

    #[test]
    fn the_launcher_entry_is_the_apps_desktop_file() {
        assert_eq!(app_uri(), "application://dev.lorendb.FilamentMail.desktop");
        // The Flatpak and the host install both name the file after the app id.
        let desktop = include_str!("../../../../assets/dev.lorendb.FilamentMail.desktop");
        assert!(desktop.contains("Name=Filament Mail"));
    }

    #[test]
    fn zero_hides_the_badge() {
        let none = properties(0);
        assert_eq!(none["count"], Value::I64(0));
        assert_eq!(none["count-visible"], Value::Bool(false));
        let some = properties(7);
        assert_eq!(some["count"], Value::I64(7));
        assert_eq!(some["count-visible"], Value::Bool(true));
    }

    #[test]
    fn the_signal_carries_the_uri_and_the_count() {
        let message = update_signal(3).unwrap();
        let header = message.header();
        assert_eq!(header.message_type(), Type::Signal);
        assert_eq!(header.path().unwrap().as_str(), PATH);
        assert_eq!(header.interface().unwrap().as_str(), INTERFACE);
        assert_eq!(header.member().unwrap().as_str(), "Update");
        assert!(
            header.destination().is_none(),
            "a broadcast has no destination"
        );
        let (uri, props): (String, HashMap<String, zbus::zvariant::OwnedValue>) =
            message.body().deserialize().unwrap();
        assert_eq!(uri, "application://dev.lorendb.FilamentMail.desktop");
        assert_eq!(
            i64::try_from(props["count"].try_clone().unwrap()).unwrap(),
            3
        );
        assert!(bool::try_from(props["count-visible"].try_clone().unwrap()).unwrap());
        // Zero hides it.
        let (_, props): (String, HashMap<String, zbus::zvariant::OwnedValue>) =
            update_signal(0).unwrap().body().deserialize().unwrap();
        assert!(!bool::try_from(props["count-visible"].try_clone().unwrap()).unwrap());
    }
}
