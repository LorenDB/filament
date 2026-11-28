mod app;
mod background;
mod html_dark;
mod html_view;
mod shell;

use app::MailApp;
use shell::AppShell;
use gpui::{
    App, Application, TitlebarOptions, WindowBackgroundAppearance, WindowDecorations,
    WindowOptions, prelude::*,
};

/// Wayland `app_id` and X11 `WM_CLASS`. Must match the installed
/// `<APP_ID>.desktop` file so the compositor groups the window with its
/// launcher and shows the app icon.
const APP_ID: &str = "dev.lorendb.FilamentMail";

/// Sample inbox, for screenshots and UI work. Live mail is unchanged.
fn demo_requested() -> bool {
    std::env::args().skip(1).any(|arg| arg == "--demo")
}

fn main() {
    let demo_mode = demo_requested();
    Application::new().run(move |cx: &mut App| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(app::initial_window_bounds(cx)),
                window_min_size: Some(gpui::size(
                    gpui::px(app::MIN_WINDOW_SIZE.0),
                    gpui::px(app::MIN_WINDOW_SIZE.1),
                )),
                titlebar: Some(TitlebarOptions {
                    title: Some("Filament Mail".into()),
                    ..Default::default()
                }),
                window_background: WindowBackgroundAppearance::Transparent,
                window_decorations: Some(WindowDecorations::Client),
                focus: true,
                app_id: Some(APP_ID.into()),
                ..Default::default()
            },
            |window, cx| {
                let app = cx.new(|cx| {
                    cx.observe_window_appearance(window, |_, window, _| {
                        window.refresh();
                    })
                    .detach();
                    MailApp::new(window, cx, demo_mode)
                });
                cx.new(|cx| AppShell::new(app, cx))
            },
        )
        .expect("failed to open Filament Mail window");
        cx.activate(true);
    });
}
