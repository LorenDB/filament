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
    App, Application, Entity, WindowBackgroundAppearance, WindowDecorations,
    WindowHandle, WindowOptions, prelude::*,
};
use shell::AppShell;

/// What the command line asks the window to do on launch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    /// Open the composer: empty for a blank message, else a `mailto:` link.
    pub compose: Option<String>,
}

impl Launch {
    /// Reads `--compose` and a `mailto:` link (how a desktop opens an address) from the
    /// arguments.
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Self {
        let mut launch = Self::default();
        for arg in args {
            if arg == "--compose" {
                launch.compose.get_or_insert_with(String::new);
            } else if arg.len() >= 7 && arg[..7].eq_ignore_ascii_case("mailto:") {
                launch.compose = Some(arg);
            }
        }
        launch
    }
}

pub fn run_desktop(demo_mode: bool, launch: Launch) {
    let (events_tx, events_rx) = flume::unbounded();
    // One instance per session: launching again shows the running one's window.
    #[cfg(target_os = "linux")]
    let bus = if demo_mode {
        None
    } else {
        match desktop::claim_instance(events_tx.clone(), launch.compose.as_deref()) {
            Some(bus) => bus,
            None => return,
        }
    };
    #[cfg(windows)]
    let shell = if demo_mode {
        None
    } else {
        match desktop::claim_instance(events_tx.clone(), launch.compose.as_deref()) {
            Some(shell) => shell,
            None => return,
        }
    };
    Application::new().run(move |cx: &mut App| {
        let _ = filament_ui::register_bundled_fonts(cx);
        filament_ui::watch_desktop_motion(cx);
        let app = cx.new(|cx| MailApp::new(cx, demo_mode));
        let settings = app.read(cx).background_settings();
        if let Some(url) = launch.compose {
            let _ = events_tx.send(desktop::DesktopEvent::Compose(url));
        }
        desktop::start(
            cx,
            app,
            settings,
            #[cfg(target_os = "linux")]
            bus,
            #[cfg(windows)]
            shell,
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
            titlebar: Some(filament_ui::fl_titlebar_options("Filament Mail")),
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

#[cfg(test)]
mod tests {
    use super::Launch;

    fn launch(args: &[&str]) -> Launch {
        Launch::from_args(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn launch_arguments_ask_for_a_composer() {
        assert_eq!(launch(&[]).compose, None);
        assert_eq!(launch(&["--demo"]).compose, None);
        assert_eq!(launch(&["--compose"]).compose.as_deref(), Some(""));
        assert_eq!(
            launch(&["MAILTO:a@example.com?subject=Hi"]).compose.as_deref(),
            Some("MAILTO:a@example.com?subject=Hi")
        );
    }
}
