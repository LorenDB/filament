//! Filament Wallpapers: mixes effects, palettes and dots into wallpapers
//! drawn in the Braille dot field of Filament's apps.
//!
//! Started without arguments it opens the window. `render` makes
//! wallpapers from presets or saved recipes without one, as the original
//! Python generator did.

// A GUI program on Windows, so starting it opens no terminal window; its
// command-line modes print to the terminal they run in.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod app;
mod cli;
mod config;
mod controls;
mod mixer;
mod portal;
mod preview;
mod settings;
mod ui;

use app::{DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE, WallpapersApp};
use gpui::{
    App, Application, Bounds, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, prelude::*, px, size,
};

const APP_ID: &str = "dev.lorendb.FilamentWallpapers";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        filament_ui::attach_parent_console();
    }
    let result = match args.first().map(String::as_str) {
        None => {
            open_window();
            Ok(())
        }
        Some("render") => cli::render(&args[1..]),
        Some("presets") => {
            cli::list_presets();
            Ok(())
        }
        Some("-h" | "--help") => {
            print!("{}", cli::HELP);
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("filament-wallpapers {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => Err(anyhow::anyhow!("unknown argument {other:?}; see --help")),
    };
    if let Err(err) = result {
        eprintln!("filament-wallpapers: {err:#}");
        std::process::exit(2);
    }
}

fn open_window() {
    Application::new().run(|cx: &mut App| {
        let _ = filament_ui::register_bundled_fonts(cx);
        let app = cx.new(WallpapersApp::new);
        let bounds = Bounds::centered(
            None,
            size(px(DEFAULT_WINDOW_SIZE.0), px(DEFAULT_WINDOW_SIZE.1)),
            cx,
        );
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(MIN_WINDOW_SIZE.0), px(MIN_WINDOW_SIZE.1))),
                titlebar: Some(filament_ui::fl_titlebar_options("Filament Wallpapers")),
                window_background: WindowBackgroundAppearance::Transparent,
                window_decorations: Some(WindowDecorations::Client),
                focus: true,
                app_id: Some(APP_ID.into()),
                ..Default::default()
            },
            |window, cx| {
                app.update(cx, |app, cx| app.attach_window(window, cx));
                app.clone()
            },
        );
        cx.activate(true);
    });
}
