//! Following the network and sleep, so mail catches up as soon as it can: the
//! network monitor portal (which works inside the Flatpak) says when the network
//! goes away and comes back, and logind says when the computer wakes up. Each
//! listens on its own thread and reports [`DesktopEvent`]s. Without the portal
//! or logind the app does without: workers retry on their own, and coming back
//! to the window catches up.

use super::DesktopEvent;
use zbus::blocking::Connection;

#[zbus::proxy(
    interface = "org.freedesktop.portal.NetworkMonitor",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait NetworkMonitor {
    fn get_available(&self) -> zbus::Result<bool>;
    fn get_connectivity(&self) -> zbus::Result<u32>;

    #[zbus(signal, name = "changed")]
    fn changed(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait LoginManager {
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

/// Reports [`DesktopEvent::Network`] when the network goes away, comes back, or
/// changes how far it reaches. At startup it speaks only if there is none.
pub fn watch_network(conn: Option<Connection>, events: flume::Sender<DesktopEvent>) {
    let _ = std::thread::Builder::new()
        .name("network-monitor".into())
        .spawn(move || {
            let Some(conn) = conn.or_else(|| Connection::session().ok()) else {
                return;
            };
            let Ok(proxy) = NetworkMonitorProxyBlocking::new(&conn) else {
                return;
            };
            let Ok(changes) = proxy.receive_changed() else {
                return;
            };
            let state = || -> Option<(bool, u32)> {
                Some((
                    proxy.get_available().ok()?,
                    proxy.get_connectivity().unwrap_or(0),
                ))
            };
            let mut last = state();
            if let Some((false, _)) = last
                && events
                    .send(DesktopEvent::Network { online: false })
                    .is_err()
            {
                return;
            }
            for _ in changes {
                let now = state();
                let Some((online, _)) = now.filter(|_| now != last) else {
                    continue;
                };
                last = now;
                if events.send(DesktopEvent::Network { online }).is_err() {
                    return;
                }
            }
        });
}

/// Reports [`DesktopEvent::Resumed`] each time the computer wakes from sleep.
pub fn watch_sleep(events: flume::Sender<DesktopEvent>) {
    let _ = std::thread::Builder::new()
        .name("sleep-monitor".into())
        .spawn(move || {
            let Ok(conn) = Connection::system() else {
                return;
            };
            let Ok(proxy) = LoginManagerProxyBlocking::new(&conn) else {
                return;
            };
            let Ok(signals) = proxy.receive_prepare_for_sleep() else {
                return;
            };
            for signal in signals {
                let waking = signal.args().is_ok_and(|args| !args.start);
                if waking && events.send(DesktopEvent::Resumed).is_err() {
                    return;
                }
            }
        });
}
