// A GUI program on Windows, so starting it opens no terminal window: Mail
// starts at login and keeps running in the tray, where a console would only be
// in the way (and closing it would end the app).
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

/// Sample inbox, for screenshots and UI work. Live mail is unchanged.
fn demo_requested() -> bool {
    std::env::args().skip(1).any(|arg| arg == "--demo")
}

fn main() {
    filament_mail::run_desktop(
        demo_requested(),
        filament_mail::Launch::from_args(std::env::args().skip(1)),
    );
}
