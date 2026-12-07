//! The tray icon's menu, the same on every desktop.

use super::DesktopEvent;

/// Menu entries: (id, label). Ids start at 1 (0 is dbusmenu's root); a `None`
/// label is a separator.
pub const MENU: [(i32, Option<&str>); 6] = [
    (1, Some("Open Filament Mail")),
    (5, Some("New message")),
    (2, Some("Check for new mail")),
    (6, Some("About Filament Mail")),
    (3, None),
    (4, Some("Quit")),
];

/// What choosing menu entry `id` asks the app to do.
pub fn menu_event(id: i32) -> Option<DesktopEvent> {
    match id {
        1 => Some(DesktopEvent::ShowWindow),
        2 => Some(DesktopEvent::SyncNow),
        4 => Some(DesktopEvent::Quit),
        5 => Some(DesktopEvent::Compose(String::new())),
        6 => Some(DesktopEvent::About),
        _ => None,
    }
}
