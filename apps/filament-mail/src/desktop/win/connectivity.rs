//! Following the network, so mail catches up as soon as it can: Windows says
//! when the network status changes (`NetworkInformation.NetworkStatusChanged`),
//! and the connection profile used for the internet says how far it reaches.
//! Waking from sleep arrives at the shell window (`WM_POWERBROADCAST`).

use super::super::DesktopEvent;
use std::time::Duration;
use windows::Networking::Connectivity::{
    NetworkConnectivityLevel, NetworkInformation, NetworkStatusChangedEventHandler,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

/// Changes come in bursts while an adapter connects or goes; the state is read
/// once they settle.
const SETTLE: Duration = Duration::from_millis(500);

/// Reports [`DesktopEvent::Network`] when the network goes away, comes back, or
/// changes how far it reaches. At startup it speaks only if there is none.
pub fn watch_network(events: flume::Sender<DesktopEvent>) {
    let _ = std::thread::Builder::new()
        .name("network-monitor".into())
        .spawn(move || {
            // The thread stays (parked on the channel) to keep the apartment
            // the handler was registered in.
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            let (changed_tx, changed) = flume::unbounded::<()>();
            let handler = NetworkStatusChangedEventHandler::new(move |_| {
                let _ = changed_tx.send(());
                Ok(())
            });
            if NetworkInformation::NetworkStatusChanged(&handler).is_err() {
                return;
            }
            let mut last = state();
            if let Some((false, _)) = last
                && events
                    .send(DesktopEvent::Network { online: false })
                    .is_err()
            {
                return;
            }
            while changed.recv().is_ok() {
                std::thread::sleep(SETTLE);
                while changed.try_recv().is_ok() {}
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

/// Whether there is a network, and how far it reaches. `None` if Windows can't
/// say.
fn state() -> Option<(bool, i32)> {
    match NetworkInformation::GetInternetConnectionProfile() {
        Ok(profile) => {
            let level = profile.GetNetworkConnectivityLevel().ok()?;
            Some((level != NetworkConnectivityLevel::None, level.0))
        }
        // No profile at all: nothing connects to the internet.
        Err(e) if e.code().is_ok() => Some((false, NetworkConnectivityLevel::None.0)),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_network_state_can_be_read() {
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        // Whatever the machine's network, Windows answers.
        let (online, level) = state().expect("a network state");
        assert_eq!(online, level != NetworkConnectivityLevel::None.0);
    }
}
