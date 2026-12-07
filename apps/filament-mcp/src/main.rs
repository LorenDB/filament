//! Filament MCP: lets AI agents use the Filament apps through the Model
//! Context Protocol, one switch per app.
//!
//! Started without arguments it opens the settings window. `serve <app>`
//! runs that app's MCP server on stdio, for an MCP client to start. The
//! servers honor the window's settings while they run.

// A GUI program on Windows, so starting it opens no terminal window; its
// command-line modes print to the terminal they run in.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod activity;
mod apps;
mod config;
mod edit;
mod locate;
mod mail;
mod server;
mod shell;
mod tools;
mod ui;

use apps::{AppKind, Options};
use config::McpConfig;
use gpui::{
    App, Application, Bounds, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, prelude::*, px, size,
};
use shell::AppShell;
use std::path::PathBuf;
use ui::{DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE, McpApp};

const APP_ID: &str = "dev.lorendb.FilamentMCP";

const HELP: &str = "\
filament-mcp: lets AI agents use the Filament apps over MCP

Usage:
  filament-mcp                       Open the settings window
  filament-mcp serve <app> [options] Run <app>'s MCP server on stdin and stdout
                                     (apps: mail, edit)
  filament-mcp -h | --help
  filament-mcp -V | --version

Each app is a separate server. It offers its tools while the app is turned
on in the settings window, and picks up changes there as it runs.

Options for `serve mail` (all read-only):
  --db PATH           Mail cache to read (default: the cache of the Filament
                      Mail install used last, on the host or as a Flatpak)
  --config PATH       Account config (default: that install's config.toml)
  --reports-dir PATH  Where export_message writes bundles
                      (default: $XDG_STATE_HOME/filamentmail/reports)
  --offline           Never contact a mail server, whatever the settings say

Settings: $XDG_CONFIG_HOME/filamentmcp/config.toml
Activity log: $XDG_STATE_HOME/filamentmcp/activity.jsonl (what was asked, never
              what came back; the settings window shows it)

Register a server with Claude Code:
  claude mcp add --scope user filament-mail -- /path/to/filament-mcp serve mail
";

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
        Some("serve") => serve(&args[1..]),
        Some("-h" | "--help") => {
            print!("{HELP}");
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("filament-mcp {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => Err(anyhow::anyhow!("unknown argument {other:?}; see --help")),
    };
    if let Err(err) = result {
        eprintln!("filament-mcp: {err:#}");
        std::process::exit(2);
    }
}

fn serve(args: &[String]) -> anyhow::Result<()> {
    let names = AppKind::ALL.map(AppKind::id).join(", ");
    let (name, rest) = args
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("serve needs an app: {names}"))?;
    let app = AppKind::from_id(name)
        .ok_or_else(|| anyhow::anyhow!("unknown app {name:?}; Filament MCP serves {names}"))?;
    let mut options = Options::default();
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let mut path = |flag: &str| -> anyhow::Result<PathBuf> {
            rest.next()
                .map(PathBuf::from)
                .ok_or_else(|| anyhow::anyhow!("{flag} needs a path"))
        };
        match (app, arg.as_str()) {
            (AppKind::Mail, "--db") => options.mail.db = Some(path("--db")?),
            (AppKind::Mail, "--config") => options.mail.config = Some(path("--config")?),
            (AppKind::Mail, "--reports-dir") => {
                options.mail.reports_dir = Some(path("--reports-dir")?)
            }
            (AppKind::Mail, "--offline") => options.mail.offline = true,
            (_, other) => anyhow::bail!("`serve {name}` has no option {other:?}; see --help"),
        }
    }
    let mut server = server::Server::new(app, options, McpConfig::path());
    if let Some(log) = activity::default_path() {
        server = server.with_activity_log(log);
    }
    server::run_stdio(server)
}

fn open_window() {
    Application::new().run(|cx: &mut App| {
        let _ = filament_ui::register_bundled_fonts(cx);
        filament_ui::watch_desktop_motion(cx);
        let app = cx.new(McpApp::new);
        let bounds = Bounds::centered(
            None,
            size(px(DEFAULT_WINDOW_SIZE.0), px(DEFAULT_WINDOW_SIZE.1)),
            cx,
        );
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(MIN_WINDOW_SIZE.0), px(MIN_WINDOW_SIZE.1))),
                titlebar: Some(filament_ui::fl_titlebar_options("Filament MCP")),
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
