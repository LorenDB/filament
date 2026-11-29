#[cfg(target_os = "android")]
mod android;
mod app;
mod background;
mod desktop;
mod html_dark;
mod html_view;
mod new_mail;
mod shell;

use app::MailApp;
use desktop::APP_ID;
use gpui::{
    App, Application, Entity, TitlebarOptions, WindowBackgroundAppearance, WindowDecorations,
    WindowHandle, WindowOptions, prelude::*,
};
use shell::AppShell;

pub fn run_desktop(demo_mode: bool) {
    let (events_tx, events_rx) = flume::unbounded();
    // One instance per session: launching again shows the running one's window.
    #[cfg(target_os = "linux")]
    let bus = if demo_mode {
        None
    } else {
        match desktop::claim_instance(events_tx.clone()) {
            Some(bus) => bus,
            None => return,
        }
    };
    Application::new().run(move |cx: &mut App| {
        let _ = filament_ui::register_bundled_fonts(cx);
        let app = cx.new(|cx| MailApp::new(cx, demo_mode));
        let settings = app.read(cx).background_settings();
        desktop::start(
            cx,
            app,
            settings,
            #[cfg(target_os = "linux")]
            bus,
            (events_tx, events_rx),
            demo_mode,
        );
        cx.activate(true);
    });
}

/// Opens the main window around `app` (at startup, or again from the tray).
pub(crate) fn open_main_window(cx: &mut App, app: Entity<MailApp>) -> Option<WindowHandle<AppShell>> {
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
            app.update(cx, |app, cx| app.attach_window(window, cx));
            cx.new(|cx| AppShell::new(app, cx))
        },
    )
    .ok()
}

#[cfg(target_os = "android")]
pub(crate) fn run_android(demo_mode: bool) {
    Application::new().run(move |cx: &mut App| {
        let _ = filament_ui::register_bundled_fonts(cx);
        cx.open_window(
            WindowOptions {
                window_bounds: None,
                window_min_size: None,
                titlebar: None,
                window_background: WindowBackgroundAppearance::Opaque,
                window_decorations: Some(WindowDecorations::Server),
                focus: true,
                app_id: Some(APP_ID.into()),
                ..Default::default()
            },
            |window, cx| {
                let app = cx.new(|cx| MailApp::new(cx, demo_mode));
                app.update(cx, |app, cx| app.attach_window(window, cx));
                cx.new(|cx| AppShell::new(app, cx))
            },
        )
        .expect("failed to open Filament Mail Android window");
        cx.activate(true);
    });
}
