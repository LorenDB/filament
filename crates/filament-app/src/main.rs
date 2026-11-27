mod app;
mod background;
mod html_dark;
mod html_view;

use app::MailApp;
use gpui::{
    App, Application, TitlebarOptions, WindowBackgroundAppearance, WindowDecorations,
    WindowOptions, prelude::*,
};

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
                titlebar: Some(TitlebarOptions {
                    title: Some("Filament Mail".into()),
                    ..Default::default()
                }),
                window_background: WindowBackgroundAppearance::Transparent,
                window_decorations: Some(WindowDecorations::Client),
                focus: true,
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    cx.observe_window_appearance(window, |_, window, _| {
                        window.refresh();
                    })
                    .detach();
                    MailApp::new(window, cx, demo_mode)
                })
            },
        )
        .expect("failed to open Filament Mail window");
        cx.activate(true);
    });
}
