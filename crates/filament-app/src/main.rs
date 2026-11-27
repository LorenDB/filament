mod app;
mod background;
mod html_dark;
mod html_view;

use app::MailApp;
use gpui::{
    App, Application, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, prelude::*, px, size,
};

/// Sample inbox, for screenshots and UI work. Live mail is unchanged.
fn demo_requested() -> bool {
    std::env::args().skip(1).any(|arg| arg == "--demo")
}

fn main() {
    let demo_mode = demo_requested();
    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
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
