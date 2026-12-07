//! The notification-area ("tray") icon: a click opens the window, a right click
//! (or the context-menu key) shows the same menu as on Linux.

use super::super::DesktopEvent;
use super::super::menu::{MENU, menu_event};
use super::{copy_wide, icon};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFY_ICON_DATA_FLAGS, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetSystemMetrics, HICON, MF_SEPARATOR,
    MF_STRING, PostMessageW, SM_CXSMICON, SM_MENUDROPALIGNMENT, SetForegroundWindow,
    SetMenuDefaultItem, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTALIGN,
    TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CONTEXTMENU, WM_NULL,
};
use windows::core::{HSTRING, PCWSTR};

/// The message the icon's clicks arrive as.
pub const WM_TRAY: u32 = WM_APP + 1;

/// The only icon the shell window has.
const ICON_ID: u32 = 1;

/// The keyboard's Enter or Space on the icon (`NIN_SELECT | NINF_KEY`).
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

/// The menu entry a click on the icon does, shown in bold.
const OPEN_ENTRY: u32 = 1;

pub struct Tray {
    hwnd: HWND,
    icon: Option<HICON>,
    /// The second line of the tooltip.
    tooltip: String,
}

/// What a click on the icon asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Click {
    Open,
    /// The menu, at these screen coordinates.
    Menu(i32, i32),
}

impl Tray {
    pub fn new(hwnd: HWND, tooltip: &str) -> Self {
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 256) as u32;
        let icon = icon::app_icon_rgba(size).and_then(|rgba| icon::hicon(&rgba, size));
        Self {
            hwnd,
            icon,
            tooltip: tooltip.to_string(),
        }
    }

    fn data(&self, flags: NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            uFlags: flags,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon.unwrap_or_default(),
            ..Default::default()
        };
        copy_wide(&mut data.szTip, &tooltip_text(&self.tooltip));
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        data
    }

    /// Adds the icon to the notification area; false if the taskbar refused (or
    /// isn't there yet).
    pub fn show(&self) -> bool {
        let data = self.data(NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP);
        unsafe {
            // Added again after Explorer restarts: drop any old one first.
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            Shell_NotifyIconW(NIM_ADD, &data).as_bool()
                && Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool()
        }
    }

    pub fn set_tooltip(&mut self, text: &str) {
        if self.tooltip == text {
            return;
        }
        self.tooltip = text.to_string();
        let data = self.data(NIF_TIP | NIF_SHOWTIP);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let data = self.data(NOTIFY_ICON_DATA_FLAGS(0));
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            if let Some(icon) = self.icon.take() {
                let _ = DestroyIcon(icon);
            }
        }
    }
}

/// The tooltip: the app's name, then what `text` says.
fn tooltip_text(text: &str) -> String {
    if text.is_empty() {
        "Filament Mail".to_string()
    } else {
        format!("Filament Mail\n{text}")
    }
}

/// Reads a `WM_TRAY` message (`NOTIFYICON_VERSION_4`: the event in the low word
/// of `lparam`, the anchor point in `wparam`).
pub fn callback(wparam: WPARAM, lparam: LPARAM) -> Option<Click> {
    let event = (lparam.0 as u32) & 0xffff;
    match event {
        NIN_SELECT | NIN_KEYSELECT => Some(Click::Open),
        WM_CONTEXTMENU => {
            let x = (wparam.0 & 0xffff) as u16 as i16 as i32;
            let y = ((wparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
            Some(Click::Menu(x, y))
        }
        _ => None,
    }
}

/// Shows the menu at `(x, y)` until an entry is chosen or it is dismissed.
pub fn show_menu(hwnd: HWND, x: i32, y: i32) -> Option<DesktopEvent> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (id, label) in MENU {
            let _ = match label {
                Some(label) => AppendMenuW(menu, MF_STRING, id as usize, &HSTRING::from(label)),
                None => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()),
            };
        }
        let _ = SetMenuDefaultItem(menu, OPEN_ENTRY, 0);
        // Without this the menu stays open when the user clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 {
            TPM_RIGHTALIGN
        } else {
            TPM_LEFTALIGN
        };
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | align,
            x,
            y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        menu_event(chosen.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_on_the_icon_open_the_window_or_the_menu() {
        let lparam = |event: u32| LPARAM(((ICON_ID << 16) | event) as isize);
        assert_eq!(callback(WPARAM(0), lparam(NIN_SELECT)), Some(Click::Open));
        assert_eq!(
            callback(WPARAM(0), lparam(NIN_KEYSELECT)),
            Some(Click::Open)
        );
        // Coordinates may be negative on a monitor left of or above the main one.
        let at = WPARAM(((0xfff6usize) << 16) | 1200);
        assert_eq!(
            callback(at, lparam(WM_CONTEXTMENU)),
            Some(Click::Menu(1200, -10))
        );
        assert_eq!(callback(WPARAM(0), lparam(0x200)), None, "mouse moves");
    }

    #[test]
    fn the_tooltip_names_the_app() {
        assert_eq!(tooltip_text(""), "Filament Mail");
        assert_eq!(
            tooltip_text("3 unread conversations in Inbox"),
            "Filament Mail\n3 unread conversations in Inbox"
        );
    }
}
