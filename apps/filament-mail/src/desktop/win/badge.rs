//! The Inbox's unread count on the window's taskbar button: an overlay icon (a
//! red disc with the number), which Windows draws over the app's icon.

use super::icon;
use resvg::usvg;
use std::sync::OnceLock;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetSystemMetrics, HICON, SM_CXSMICON};
use windows::core::{HSTRING, PCWSTR};

/// Talks to the taskbar from the UI thread (COM there is set up by gpui).
#[derive(Default)]
pub struct Badge {
    taskbar: Option<ITaskbarList3>,
    /// The window and count last shown, so an unchanged count isn't redrawn.
    shown: Option<(isize, usize)>,
}

impl Badge {
    /// Shows `count` on the taskbar button of window `hwnd`; 0 takes it away.
    /// Fails (to be tried again later) while the button doesn't exist yet.
    pub fn set(&mut self, hwnd: isize, count: usize) {
        if self.shown == Some((hwnd, count)) {
            return;
        }
        if self.taskbar.is_none() {
            self.taskbar = unsafe {
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                    .ok()
                    .filter(|t| t.HrInit().is_ok())
            };
        }
        let Some(taskbar) = &self.taskbar else {
            return;
        };
        let window = HWND(hwnd as *mut _);
        let set = if count == 0 {
            unsafe { taskbar.SetOverlayIcon(window, HICON::default(), PCWSTR::null()) }
        } else {
            let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
            let Some(icon) = render(count, size).and_then(|rgba| icon::hicon(&rgba, size)) else {
                return;
            };
            let description = HSTRING::from(match count {
                1 => "1 unread conversation".to_string(),
                n => format!("{n} unread conversations"),
            });
            // The taskbar keeps its own copy.
            let set = unsafe { taskbar.SetOverlayIcon(window, icon, &description) };
            let _ = unsafe { DestroyIcon(icon) };
            set
        };
        self.shown = set.is_ok().then_some((hwnd, count));
    }

    /// Forgets what was shown, as for a window that closed.
    pub fn reset(&mut self) {
        self.shown = None;
    }
}

/// What the badge says: the count, or "99+" past two digits.
fn label(count: usize) -> String {
    if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    }
}

/// The bold system font, loaded once for every badge drawn.
fn options() -> &'static usvg::Options<'static> {
    static OPTIONS: OnceLock<usvg::Options<'static>> = OnceLock::new();
    OPTIONS.get_or_init(|| {
        let mut options = usvg::Options::default();
        let fonts = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| r"C:\Windows".into())
            .join("Fonts");
        let db = options.fontdb_mut();
        for file in ["segoeuib.ttf", "arialbd.ttf"] {
            let _ = db.load_font_file(fonts.join(file));
        }
        if db.is_empty() {
            db.load_system_fonts();
        }
        options
    })
}

/// The badge at `size` pixels, as straight RGBA.
fn render(count: usize, size: u32) -> Option<Vec<u8>> {
    let text = label(count);
    // Smaller type for more digits, so they stay inside the disc.
    let font_size = match text.chars().count() {
        1 => 12.5,
        2 => 10.5,
        _ => 7.5,
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">
<circle cx="8" cy="8" r="8" fill="#c42b1c"/>
<text x="8" y="8" dy="0.36em" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="700" font-size="{font_size}" fill="#ffffff">{text}</text>
</svg>"##
    );
    icon::render_rgba(&svg, size, options())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_past_two_digits_are_shortened() {
        assert_eq!(label(1), "1");
        assert_eq!(label(99), "99");
        assert_eq!(label(100), "99+");
    }

    #[test]
    fn the_badge_draws_its_number() {
        for count in [1, 42, 1000] {
            let rgba = render(count, 32).expect("rendered");
            // White text over the red disc: some pixels are white, most red.
            let white = rgba
                .chunks(4)
                .filter(|p| p[0] > 230 && p[1] > 230 && p[2] > 230 && p[3] > 230)
                .count();
            assert!(white > 10, "{count}: no number drawn");
            assert_eq!(
                &rgba[(16 * 32 + 1) * 4..(16 * 32 + 1) * 4 + 4],
                &[0xc4, 0x2b, 0x1c, 0xff]
            );
        }
    }
}
