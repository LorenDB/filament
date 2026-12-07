// A GUI program on Windows, so starting it opens no terminal window.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod app;
mod document;
mod instance;
mod print;
mod shell;
mod watcher;
mod workspace;

use app::{EditApp, MIN_WINDOW_SIZE};
use futures::StreamExt;
use gpui::{
    App, Application, WindowBackgroundAppearance, WindowDecorations, WindowOptions, prelude::*, px,
    size,
};
use instance::{APP_ID, Claim, Launch};
use shell::AppShell;
use std::path::PathBuf;

fn main() {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let launch = Launch::from_args(std::env::args().skip(1), &cwd);

    // One window per session: a launch while Edit runs opens its files there.
    let (requests_tx, mut requests) = futures::channel::mpsc::unbounded();
    let bus = if launch.joins_running() {
        match instance::claim(requests_tx, &launch) {
            Claim::HandedOver => return,
            Claim::First(bus) => Some(bus),
            Claim::NoBus => None,
        }
    } else {
        None
    };

    Application::new().run(move |cx: &mut App| {
        let _ = filament_ui::register_bundled_fonts(cx);
        filament_ui::watch_desktop_motion(cx);
        let Launch { demo, paths, .. } = launch;
        let app = cx.new(|cx| EditApp::new(paths, demo, cx));
        let window_bounds = app.read(cx).saved_window_bounds(cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(window_bounds),
                window_min_size: Some(size(px(MIN_WINDOW_SIZE.0), px(MIN_WINDOW_SIZE.1))),
                titlebar: Some(filament_ui::fl_titlebar_options("Filament Edit")),
                window_background: WindowBackgroundAppearance::Transparent,
                window_decorations: Some(WindowDecorations::Client),
                focus: true,
                app_id: Some(APP_ID.into()),
                ..Default::default()
            },
            |window, cx| {
                app.update(cx, |app, cx| app.attach_window(window, cx));
                cx.new(|cx| AppShell::new(app.clone(), cx))
            },
        );
        if let Ok(window) = window {
            cx.spawn(async move |cx| {
                // Holds the bus name for as long as Edit runs.
                let _bus = bus;
                while let Some(request) = requests.next().await {
                    let opened = cx.update(|cx| {
                        app.update(cx, |app, cx| app.open_from_elsewhere(request.paths, cx));
                        window.update(cx, |_, window, _| match &request.activation_token {
                            Some(token) => window.activate_window_with_token(token),
                            None => window.activate_window(),
                        })
                    });
                    if opened.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.activate(true);
    });
}
