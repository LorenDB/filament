mod app;
mod document;
mod editor;
mod shell;
mod watcher;
mod workspace;

use app::{EditApp, MIN_WINDOW_SIZE};
use gpui::{
    App, Application, TitlebarOptions, WindowBackgroundAppearance, WindowDecorations,
    WindowOptions, prelude::*, px, size,
};
use shell::AppShell;
use std::path::PathBuf;

const APP_ID: &str = "dev.lorendb.FilamentEdit";

fn main() {
    let mut demo_mode = false;
    let mut initial_paths = Vec::new();
    for arg in std::env::args().skip(1) {
        if arg == "--demo" {
            demo_mode = true;
        } else {
            initial_paths.push(PathBuf::from(arg));
        }
    }

    Application::new().run(move |cx: &mut App| {
        let _ = filament_ui::register_bundled_fonts(cx);
        let app = cx.new(|cx| EditApp::new(initial_paths, demo_mode, cx));
        let window_bounds = app.read(cx).saved_window_bounds(cx);
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(window_bounds),
                window_min_size: Some(size(px(MIN_WINDOW_SIZE.0), px(MIN_WINDOW_SIZE.1))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Filament Edit".into()),
                    ..Default::default()
                }),
                window_background: WindowBackgroundAppearance::Transparent,
                window_decorations: Some(WindowDecorations::Client),
                focus: true,
                app_id: Some(APP_ID.into()),
                ..Default::default()
            },
            |window, cx| {
                app.update(cx, |app, cx| app.attach_window(window, cx));
                cx.new(|cx| AppShell::new(app, cx))
            },
        );
        cx.activate(true);
    });
}
