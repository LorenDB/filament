//! One instance per session: the first owns the app's bus name; a later launch
//! (the app menu while it sits in the tray) asks it to show its window and exits.

use super::{APP_ID, DesktopEvent};
use zbus::blocking::Connection;
use zbus::fdo::{RequestNameFlags, RequestNameReply};

const PATH: &str = "/dev/lorendb/FilamentMail";

pub enum Claim {
    /// This is the instance. The connection also serves the tray and notifications.
    First(Connection),
    /// Another instance is running and was asked to show its window.
    AlreadyRunning,
    /// No session bus: run without background features.
    NoBus,
}

struct Instance {
    events: flume::Sender<DesktopEvent>,
}

#[zbus::interface(name = "dev.lorendb.FilamentMail")]
impl Instance {
    /// Shows (or opens) the main window.
    fn activate(&self) {
        let _ = self.events.send(DesktopEvent::ShowWindow);
    }

    /// Opens the composer: blank for an empty string, else from a `mailto:` link.
    fn compose(&self, url: &str) {
        let _ = self.events.send(DesktopEvent::Compose(url.to_string()));
    }
}

pub fn claim(events: flume::Sender<DesktopEvent>, compose: Option<&str>) -> Claim {
    let Ok(conn) = Connection::session() else {
        return Claim::NoBus;
    };
    if conn.object_server().at(PATH, Instance { events }).is_err() {
        return Claim::First(conn);
    }
    match conn.request_name_with_flags(APP_ID, RequestNameFlags::DoNotQueue.into()) {
        Err(zbus::Error::NameTaken) | Ok(RequestNameReply::Exists | RequestNameReply::InQueue) => {
            let shown = match compose {
                Some(url) => conn.call_method(Some(APP_ID), PATH, Some(APP_ID), "Compose", &(url,)),
                None => conn.call_method(Some(APP_ID), PATH, Some(APP_ID), "Activate", &()),
            };
            // An owner that doesn't answer (stuck, or an older build without
            // `Activate`) shouldn't keep the app from starting.
            if shown.is_ok() {
                Claim::AlreadyRunning
            } else {
                Claim::First(conn)
            }
        }
        _ => Claim::First(conn),
    }
}
