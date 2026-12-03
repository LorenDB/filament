//! The settings window: an app list on the left and, for the selected app,
//! its switch, options, tools and how to connect a client.
//!
//! Every change is saved at once. Running servers read the file before each
//! request, so agents see a change on their next call.

mod activity;

use crate::apps::{AppKind, Options};
use crate::config::McpConfig;
use crate::locate;
use crate::server::Health;
use activity::ActivityState;
use filament_ui::{
    BrailleField, BrailleMask, BraillePattern, ButtonVariant, FONT_MONO, FONT_SANS, FieldSlot,
    FilamentTheme, FlFocusRoot, Icon, StatusKind, ThemeMode, ThemePreference, canonical_key,
    fl_button, fl_button_with_icon, fl_icon_button, fl_kbd, fl_status_square, fl_window_controls,
    fl_window_resize_frame, fl_yscroll_overlay,
};
use gpui::{
    AnyElement, ClipboardItem, Context, Decorations, Div, Entity, FocusHandle, FontWeight,
    KeyDownEvent, MouseButton, Render, ScrollHandle, SharedString, Task, Window, WindowControlArea,
    div, prelude::*, px,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

pub const MIN_WINDOW_SIZE: (f32, f32) = (640.0, 480.0);
pub const DEFAULT_WINDOW_SIZE: (f32, f32) = (920.0, 680.0);
const RAIL_WIDTH: f32 = 236.0;
const NOTICE_TIME: Duration = Duration::from_secs(3);

/// What the settings window knows about an app, worked out off the UI thread.
#[derive(Clone)]
struct AppStatus {
    health: Health,
    /// (name, title) of each tool the app offers under the current settings.
    tools: Vec<(String, String)>,
}

/// How an MCP client starts a server: through Flatpak inside the sandbox,
/// else by this binary's path.
#[derive(Clone)]
pub struct Launch {
    program: String,
    prefix: Vec<String>,
}

impl Launch {
    pub fn detect() -> Self {
        if let Some(id) = std::env::var("FLATPAK_ID").ok().filter(|id| !id.is_empty()) {
            return Self {
                program: "flatpak".to_string(),
                prefix: vec!["run".to_string(), id],
            };
        }
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "filament-mcp".to_string());
        Self {
            program: exe,
            prefix: Vec::new(),
        }
    }

    fn args(&self, app: AppKind) -> Vec<String> {
        let mut args = self.prefix.clone();
        args.extend(["serve".to_string(), app.id().to_string()]);
        args
    }

    /// The Claude Code command that registers `app` for every project.
    pub fn claude_command(&self, app: AppKind) -> String {
        let mut words = vec![
            "claude".to_string(),
            "mcp".to_string(),
            "add".to_string(),
            "--scope".to_string(),
            "user".to_string(),
            app.server_name().to_string(),
            "--".to_string(),
            self.program.clone(),
        ];
        words.extend(self.args(app));
        words
            .iter()
            .map(|w| shell_quote(w))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The `mcpServers` entry most other clients read.
    pub fn json_config(&self, app: AppKind) -> String {
        let value = serde_json::json!({
            "mcpServers": {
                app.server_name(): {
                    "command": self.program,
                    "args": self.args(app),
                }
            }
        });
        serde_json::to_string_pretty(&value).unwrap_or_default()
    }
}

/// `word` quoted for a POSIX shell when it needs it.
fn shell_quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@,+".contains(c));
    if plain {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// `path` with the home folder written as `~`.
fn tilde(path: &std::path::Path) -> String {
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

pub struct McpApp {
    focus_handle: FocusHandle,
    field: Entity<BrailleField>,
    slot: FieldSlot,
    settings_path: PathBuf,
    config: McpConfig,
    /// Why the settings file could not be read. Nothing is saved over it
    /// until it is fixed, and every app stays off meanwhile.
    config_error: Option<String>,
    theme_pref: ThemePreference,
    theme_mode: ThemeMode,
    selected: AppKind,
    status: HashMap<AppKind, AppStatus>,
    status_task: Option<Task<()>>,
    notice: Option<SharedString>,
    notice_task: Option<Task<()>>,
    page_scroll: ScrollHandle,
    launch: Launch,
    /// The Activity page, and whether it is the one showing.
    activity: ActivityState,
}

impl McpApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let settings_path = McpConfig::path();
        let (config, config_error) = match McpConfig::load_from(&settings_path) {
            Ok(config) => (config, None),
            Err(err) => (McpConfig::default(), Some(format!("{err:#}"))),
        };
        let theme_pref = ThemePreference::from_config_str(&config.theme);
        let theme_mode = theme_pref.resolve(gpui::WindowAppearance::Dark);
        let field = cx
            .new(|cx| BrailleField::new(theme_mode, BraillePattern::Still, BrailleMask::Edges, cx));
        let slot = field.read(cx).slot();
        let mut app = Self {
            focus_handle: cx.focus_handle(),
            field,
            slot,
            settings_path,
            config,
            config_error,
            theme_pref,
            theme_mode,
            selected: AppKind::ALL[0],
            status: HashMap::new(),
            status_task: None,
            notice: None,
            notice_task: None,
            page_scroll: ScrollHandle::new(),
            launch: Launch::detect(),
            activity: ActivityState::new(activity::log_paths()),
        };
        app.refresh_status(cx);
        app.start_activity_poll(cx);
        app
    }

    pub fn attach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_mode = self.theme_pref.resolve(window.appearance());
        self.sync_field_theme(cx);
        filament_ui::fl_focus_home(&self.focus_handle, window, cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref == ThemePreference::System {
                this.theme_mode = this.theme_pref.resolve(window.appearance());
                this.sync_field_theme(cx);
                cx.notify();
            }
        })
        .detach();
        // Documents, caches and other apps' settings change while the window
        // is away; look again when it comes back.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.reload_settings(cx);
                this.refresh_status(cx);
            }
        })
        .detach();
    }

    pub fn braille_field(&self) -> Entity<BrailleField> {
        self.field.clone()
    }

    pub fn theme_mode(&self) -> ThemeMode {
        self.theme_mode
    }

    fn sync_field_theme(&self, cx: &mut Context<Self>) {
        let mode = self.theme_mode;
        self.field.update(cx, |f, cx| {
            if f.set_theme(mode) {
                cx.notify();
            }
        });
    }

    /// Picks up edits made elsewhere (by hand, or another window).
    fn reload_settings(&mut self, cx: &mut Context<Self>) {
        match McpConfig::load_from(&self.settings_path) {
            Ok(config) => {
                if config != self.config || self.config_error.is_some() {
                    self.config = config;
                    self.config_error = None;
                    cx.notify();
                }
            }
            Err(err) => {
                self.config_error = Some(format!("{err:#}"));
                cx.notify();
            }
        }
    }

    /// Applies `change` to the settings and saves them.
    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut McpConfig)) {
        if self.config_error.is_some() {
            self.show_notice("Fix the settings file first; changes are not saved", cx);
            return;
        }
        change(&mut self.config);
        if let Err(err) = self.config.save_to(&self.settings_path) {
            self.show_notice(format!("Could not save the settings: {err:#}"), cx);
        }
        self.refresh_status(cx);
        cx.notify();
    }

    fn toggle_app(&mut self, app: AppKind, cx: &mut Context<Self>) {
        let on = !app.enabled(&self.config);
        self.change(cx, |c| app.set_enabled(c, on));
    }

    /// Works out each app's status and tools in the background.
    fn refresh_status(&mut self, cx: &mut Context<Self>) {
        let config = self.config.clone();
        self.status_task = Some(cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async move {
                    AppKind::ALL
                        .into_iter()
                        .map(|app| {
                            let provider = app.provider(&config, &Options::default());
                            let tools = provider
                                .tools()
                                .iter()
                                .map(|t| {
                                    let field = |k: &str| t[k].as_str().unwrap_or("").to_string();
                                    (field("name"), field("title"))
                                })
                                .collect();
                            let health = provider.health();
                            (app, AppStatus { health, tools })
                        })
                        .collect::<HashMap<_, _>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.status = status;
                cx.notify();
            });
        }));
    }

    fn show_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        self.notice_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_TIME).await;
            let _ = this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn copy(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_notice(format!("Copied {what}"), cx);
    }

    fn copy_claude_command(&mut self, cx: &mut Context<Self>) {
        let command = self.launch.claude_command(self.selected);
        self.copy(command, "the Claude Code command", cx);
    }

    fn copy_json_config(&mut self, cx: &mut Context<Self>) {
        let json = self.launch.json_config(self.selected);
        self.copy(json, "the client configuration", cx);
    }

    fn select(&mut self, app: AppKind, cx: &mut Context<Self>) {
        if self.selected != app || self.activity.open {
            self.activity.open = false;
            self.selected = app;
            self.page_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
            cx.notify();
        }
    }

    fn select_step(&mut self, step: isize, cx: &mut Context<Self>) {
        // The Activity page follows the apps.
        let all = AppKind::ALL;
        let at = match self.activity.open {
            true => all.len(),
            false => all.iter().position(|a| *a == self.selected).unwrap_or(0),
        } as isize;
        let next = (at + step).clamp(0, all.len() as isize) as usize;
        match all.get(next) {
            Some(app) => self.select(*app, cx),
            None => self.show_activity(cx),
        }
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let mode = self.theme_mode.toggle();
        self.theme_mode = mode;
        self.theme_pref = match mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
        let pref = self.theme_pref.as_config_str().to_string();
        self.sync_field_theme(cx);
        if self.config_error.is_none() {
            self.config.theme = pref;
            let _ = self.config.save_to(&self.settings_path);
        }
        cx.notify();
    }

    fn add_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let start = self
            .config
            .edit
            .folders
            .last()
            .and_then(|p| p.parent().map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new().set_title("Share folders with agents");
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    dialog.pick_folders()
                })
                .await;
            if let Some(dirs) = picked {
                let _ = this.update(cx, |this, cx| {
                    this.change(cx, |c| {
                        for dir in dirs {
                            if !c.edit.folders.contains(&dir) {
                                c.edit.folders.push(dir);
                            }
                        }
                    });
                });
            }
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        let key = canonical_key(&ks.key);
        // Tab and Shift+Tab step through the window's buttons; with one focused, any
        // other key gives focus back to the window and does what it always does.
        if filament_ui::fl_route_control_key(&self.focus_handle, ks, window, cx) {
            cx.stop_propagation();
            return;
        }
        if let Some(forward) = filament_ui::tab_direction(ks) {
            filament_ui::fl_focus_step(forward, window);
            cx.stop_propagation();
            return;
        }
        let handled = match (ctrl, shift, key.as_str()) {
            (false, false, "up" | "k") => {
                self.select_step(-1, cx);
                true
            }
            (false, false, "down" | "j") => {
                self.select_step(1, cx);
                true
            }
            (false, false, "escape") if self.cancel_clear_activity(cx) => true,
            (false, false, "space") if !self.activity.open => {
                self.toggle_app(self.selected, cx);
                true
            }
            (true, false, "c") => {
                self.copy_claude_command(cx);
                true
            }
            (true, true, "c") => {
                self.copy_json_config(cx);
                true
            }
            (true, false, "o") if self.selected == AppKind::Edit => {
                self.add_folder_dialog(cx);
                true
            }
            (true, false, "r") | (false, false, "f5") => {
                self.reload_settings(cx);
                self.refresh_status(cx);
                self.show_notice("Checked again", cx);
                true
            }
            (true, true, "t") => {
                self.toggle_theme(cx);
                true
            }
            (true, false, "q" | "w") => {
                window.remove_window();
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    fn render_title_bar(
        &self,
        theme: &FilamentTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let is_csd = matches!(window.window_decorations(), Decorations::Client { .. });
        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .when(!is_csd, |d| d.pr(px(10.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                fl_icon_button(
                    "btn-refresh",
                    Icon::Sync,
                    "Check again",
                    Some("Ctrl+R".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.reload_settings(cx);
                    this.refresh_status(cx);
                    this.show_notice("Checked again", cx);
                })),
            )
            .child(
                fl_icon_button(
                    "btn-theme",
                    if self.theme_mode == ThemeMode::Dark {
                        Icon::Sun
                    } else {
                        Icon::Moon
                    },
                    "Toggle theme",
                    Some("Ctrl+Shift+T".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx))),
            )
            .when(is_csd, |d| {
                d.child(fl_window_controls(
                    theme,
                    window.is_maximized(),
                    |_, window, _| window.remove_window(),
                ))
            });

        div()
            .id("top-bar")
            .w_full()
            .h(theme.sp(44.0))
            .flex_shrink_0()
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .when(is_csd, |d| {
                // Touch drags on a window-drag area move the window.
                d.window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |event, window, _| {
                        if event.click_count == 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    })
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .pl(px(16.0))
                    .child(div().w(px(8.0)).h(px(8.0)).bg(theme.sig))
                    .child(
                        div()
                            .text_size(theme.sz(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink)
                            .child("Filament MCP"),
                    )
                    .child(
                        div()
                            .text_size(theme.sz(12.0))
                            .text_color(theme.mute)
                            .truncate()
                            .child("Agent access to the Filament apps"),
                    ),
            )
            .child(right)
    }

    fn render_rail(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let mut list = div().flex().flex_col().gap(px(2.0));
        for app in AppKind::ALL {
            let on = self.config_error.is_none() && app.enabled(&self.config);
            let selected = app == self.selected && !self.activity.open;
            let problem = on && self.status.get(&app).is_some_and(|s| !s.health.ok);
            list = list.child(
                div()
                    .id(SharedString::from(format!("rail-{}", app.id())))
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .border_l_2()
                    .border_color(if selected {
                        theme.sig
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |d| d.bg(theme.selected))
                    .hover(move |s| {
                        s.bg(if selected {
                            theme.selected
                        } else {
                            theme.hover
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.select(app, cx)))
                    .child(fl_status_square(
                        match (on, problem) {
                            (false, _) => StatusKind::Idle,
                            (true, true) => StatusKind::Warning,
                            (true, false) => StatusKind::Active,
                        },
                        theme,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.sz(13.0))
                            .font_weight(if selected {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if selected { theme.ink } else { theme.mute })
                            .truncate()
                            .child(app.title()),
                    )
                    .child(
                        div()
                            .text_size(theme.sz(11.5))
                            .text_color(theme.mute)
                            .child(if on { "On" } else { "Off" }),
                    ),
            );
        }

        self.slot.clear();
        div()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .child(
                div()
                    .bg(theme.surf)
                    .pb(px(8.0))
                    .border_b_1()
                    .border_color(theme.line)
                    .child(section_label("APPS", theme).px(px(14.0)).pt(px(14.0)))
                    .child(list)
                    .child(self.render_activity_rail(theme, cx)),
            )
            // The Braille field shows through this empty stretch.
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.slot.placeholder()),
            )
            .child(
                div()
                    .bg(theme.surf)
                    .border_t_1()
                    .border_color(theme.line)
                    .px(px(14.0))
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .text_size(theme.sz(11.5))
                    .text_color(theme.mute)
                    .child(
                        "Each app is its own MCP server, so you connect only the ones you want. \
                         Filament apps appear here as they learn to work with agents.",
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(fl_kbd("↑↓", theme))
                            .child("select")
                            .child(fl_kbd("Space", theme))
                            .child("on/off"),
                    ),
            )
    }

    fn render_page(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        if self.activity.open {
            return self.render_activity_page(theme, cx);
        }
        let app = self.selected;
        let on = self.config_error.is_none() && app.enabled(&self.config);
        let status = self.status.get(&app);

        let header = div()
            .flex()
            .flex_row()
            .items_start()
            .justify_between()
            .gap(px(20.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(theme.sz(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.ink)
                            .child(app.title()),
                    )
                    .child(
                        div()
                            .text_size(theme.sz(13.0))
                            .line_height(theme.sz(19.0))
                            .text_color(theme.mute)
                            .child(app.summary()),
                    ),
            )
            .child(
                fl_button(
                    "app-switch",
                    if on { "On" } else { "Off" },
                    Some("Space".into()),
                    if on {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    theme,
                )
                .min_w(px(92.0))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_app(app, cx))),
            );

        let status_box = self.render_status(app, on, status, theme);

        let mut page = div()
            .id("page")
            .flex()
            .flex_col()
            .gap(px(26.0))
            .px(px(32.0))
            .pt(px(28.0))
            .pb(px(40.0))
            .child(header)
            .child(status_box)
            .child(section(
                "SETTINGS",
                theme,
                match app {
                    AppKind::Mail => self.render_mail_settings(theme, cx),
                    AppKind::Edit => self.render_edit_settings(theme, cx),
                },
            ));

        if let Some(status) = status {
            let mut tools = div().flex().flex_col();
            for (name, title) in &status.tools {
                tools = tools.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(16.0))
                        .py(px(5.0))
                        .child(
                            div()
                                .w(px(170.0))
                                .flex_shrink_0()
                                .font_family(FONT_MONO)
                                .text_size(theme.sz(12.0))
                                .text_color(theme.ink)
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .text_size(theme.sz(12.5))
                                .text_color(theme.mute)
                                .child(title.clone()),
                        ),
                );
            }
            let label = format!("TOOLS · {}", status.tools.len());
            page = page.child(section_owned(label, theme, tools.into_any_element()));
        }

        page = page.child(section(
            "CONNECT A CLIENT",
            theme,
            self.render_connect(theme, cx),
        ));

        fl_yscroll_overlay(&self.page_scroll, theme, "page-sb", page)
            .flex_1()
            .into_any_element()
    }

    fn render_status(
        &self,
        app: AppKind,
        on: bool,
        status: Option<&AppStatus>,
        theme: &FilamentTheme,
    ) -> Div {
        let (kind, title, detail): (StatusKind, String, String) =
            if let Some(err) = &self.config_error {
                (
                    StatusKind::Error,
                    "The settings file could not be read".to_string(),
                    format!("Every app is off until it is fixed or removed. {err}"),
                )
            } else if !on {
                (
                    StatusKind::Idle,
                    "Off".to_string(),
                    format!(
                        "Agents connected to {} see no tools. Turning it on makes them appear \
                     without restarting the agent.",
                        app.server_name()
                    ),
                )
            } else {
                match status {
                    None => (StatusKind::Idle, "Checking…".to_string(), String::new()),
                    Some(s) => (
                        if s.health.ok {
                            StatusKind::Active
                        } else {
                            StatusKind::Warning
                        },
                        s.health.summary.clone(),
                        s.health.detail.clone(),
                    ),
                }
            };
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(12.0))
            .px(px(16.0))
            .py(px(12.0))
            .bg(theme.surf)
            .border_1()
            .border_color(match kind {
                StatusKind::Error => theme.danger.opacity(0.6),
                StatusKind::Warning => theme.warn.opacity(0.6),
                _ => theme.line,
            })
            .child(div().pt(px(5.0)).child(fl_status_square(kind, theme)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(theme.sz(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink)
                            .child(title),
                    )
                    .when(!detail.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(theme.sz(12.0))
                                .text_color(theme.mute)
                                .child(detail),
                        )
                    }),
            )
    }

    fn render_mail_settings(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let fetch = self.config.mail.fetch_from_server;
        setting_row(
            "Fetch from the mail server",
            "Lets get_message_source and export_message download a message's original source \
             over IMAP, read-only, so it stays unread. Off keeps agents to what Filament Mail \
             has cached.",
            switch("set-mail-fetch", fetch, theme)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.change(cx, |c| c.mail.fetch_from_server = !c.mail.fetch_from_server)
                }))
                .into_any_element(),
            theme,
        )
        .into_any_element()
    }

    fn render_edit_settings(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let recent = self.config.edit.recent_files;
        let mut folders = div().flex().flex_col().gap(px(4.0));
        if self.config.edit.folders.is_empty() {
            folders = folders.child(
                div()
                    .py(px(10.0))
                    .px(px(12.0))
                    .border_1()
                    .border_color(theme.line)
                    .text_size(theme.sz(12.5))
                    .text_color(theme.mute)
                    .child("No folders shared yet."),
            );
        }
        for (i, folder) in self.config.edit.folders.iter().enumerate() {
            let exists = folder.is_dir();
            let folder_owned = folder.clone();
            folders = folders.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .pl(px(12.0))
                    .pr(px(4.0))
                    .py(px(4.0))
                    .bg(theme.surf)
                    .border_1()
                    .border_color(theme.line)
                    .child(filament_ui::fl_icon(
                        Icon::Folder,
                        theme.sf(14.0),
                        if exists { theme.mute } else { theme.warn },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(12.0))
                            .text_color(theme.ink)
                            .truncate()
                            .child(tilde(folder)),
                    )
                    .when(!exists, |d| {
                        d.child(
                            div()
                                .text_size(theme.sz(11.5))
                                .text_color(theme.warn)
                                .child("not found"),
                        )
                    })
                    .child(
                        fl_icon_button(
                            SharedString::from(format!("rm-folder-{i}")),
                            Icon::Close,
                            "Stop sharing this folder",
                            None,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let gone = folder_owned.clone();
                            this.change(cx, |c| c.edit.folders.retain(|f| *f != gone));
                        })),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .child(setting_row(
                "Recent files",
                "Also share the files Filament Edit lists as recently opened, wherever they are.",
                switch("set-edit-recent", recent, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.change(cx, |c| c.edit.recent_files = !c.edit.recent_files)
                    }))
                    .into_any_element(),
                theme,
            ))
            .child(setting_row(
                "Shared folders",
                "Agents can read the Markdown and text documents in these folders and the \
                 folders inside them, except hidden and build folders, as Filament Edit's \
                 sidebar shows them.",
                fl_button_with_icon(
                    "add-folder",
                    Icon::Plus,
                    "Add folder",
                    Some("Ctrl+O".into()),
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.add_folder_dialog(cx)))
                .into_any_element(),
                theme,
            ))
            .child(folders)
            .when(locate::sandboxed(), |d| {
                d.child(
                    div()
                        .pt(px(8.0))
                        .text_size(theme.sz(11.5))
                        .text_color(theme.mute)
                        .child("This Flatpak can read folders in your home folder."),
                )
            })
            .into_any_element()
    }

    fn render_connect(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> AnyElement {
        let app = self.selected;
        let code_block = |text: String| {
            let mut block = div()
                .flex()
                .flex_col()
                .px(px(12.0))
                .py(px(10.0))
                .bg(theme.surf)
                .border_1()
                .border_color(theme.line)
                .font_family(FONT_MONO)
                .text_size(theme.sz(12.0))
                .line_height(theme.sz(18.0))
                .text_color(theme.ink);
            for line in text.lines() {
                block = block.child(div().child(line.to_string()));
            }
            block
        };
        let heading = |title: &'static str, detail: &'static str, button: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_end()
                .justify_between()
                .gap(px(16.0))
                .pb(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(theme.sz(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.ink)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(theme.sz(12.0))
                                .text_color(theme.mute)
                                .child(detail),
                        ),
                )
                .child(button)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(heading(
                        "Claude Code",
                        "Run this once in a terminal to use it in every project.",
                        fl_button(
                            "copy-claude",
                            "Copy",
                            Some("Ctrl+C".into()),
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.copy_claude_command(cx)))
                        .into_any_element(),
                    ))
                    .child(code_block(self.launch.claude_command(app))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(heading(
                        "Other clients",
                        "Add this server to the client's mcpServers settings.",
                        fl_button(
                            "copy-json",
                            "Copy",
                            Some("Ctrl+Shift+C".into()),
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.copy_json_config(cx)))
                        .into_any_element(),
                    ))
                    .child(code_block(self.launch.json_config(app))),
            )
            .into_any_element()
    }

    fn render_status_bar(&self, theme: &FilamentTheme) -> Div {
        div()
            .w_full()
            .h(theme.sp(28.0))
            .flex_shrink_0()
            .px(px(14.0))
            .bg(theme.surf)
            .border_t_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .text_size(theme.sz(11.5))
            .text_color(theme.mute)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("Settings: {}", tilde(&self.settings_path))),
            )
            .when_some(self.notice.clone(), |d, notice| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .text_color(theme.ink)
                        .child(div().w(px(6.0)).h(px(6.0)).bg(theme.sig))
                        .child(notice),
                )
            })
    }
}

fn section_label(text: impl Into<SharedString>, theme: &FilamentTheme) -> Div {
    div()
        .pb(px(8.0))
        .text_size(theme.sz(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.mute)
        .child(text.into())
}

fn section(label: &'static str, theme: &FilamentTheme, body: AnyElement) -> Div {
    section_owned(label.to_string(), theme, body)
}

fn section_owned(label: String, theme: &FilamentTheme, body: AnyElement) -> Div {
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .border_b_1()
                .border_color(theme.line)
                .mb(px(4.0))
                .child(section_label(label, theme)),
        )
        .child(body)
}

fn setting_row(
    title: &'static str,
    detail: &'static str,
    control: AnyElement,
    theme: &FilamentTheme,
) -> Div {
    div()
        .py(px(11.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_color(theme.ink)
                        .text_size(theme.sz(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(12.0))
                        .child(detail),
                ),
        )
        .child(control)
}

/// An On/Off button, as in Filament Mail's settings.
fn switch(id: &'static str, on: bool, theme: &FilamentTheme) -> gpui::Stateful<Div> {
    fl_button(
        id,
        if on { "On" } else { "Off" },
        None,
        ButtonVariant::Secondary,
        theme,
    )
    .min_w(px(64.0))
}

impl Render for McpApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = FilamentTheme::from_mode(self.theme_mode);
        let is_csd = matches!(window.window_decorations(), Decorations::Client { .. });
        let (l, t, r, b) =
            filament_ui::csd_edge_insets(window.window_decorations(), window.is_maximized());
        let has_inset = [l, t, r, b].iter().any(|v| *v > px(0.0));

        let frame = div()
            .id("filament-mcp-root")
            .font_family(FONT_SANS)
            .fl_focus_root(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .overflow_hidden()
            .text_color(theme.ink)
            .flex()
            .flex_col()
            .when(is_csd && has_inset, |d| {
                d.border_1().border_color(theme.line)
            })
            .child(self.render_title_bar(&theme, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(self.render_rail(&theme, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(theme.bg)
                            .flex()
                            .flex_col()
                            .child(self.render_page(&theme, cx)),
                    ),
            )
            .child(self.render_status_bar(&theme));

        fl_window_resize_frame(frame, window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_quote_what_the_shell_would_split() {
        let launch = Launch {
            program: "/opt/My Apps/filament-mcp".to_string(),
            prefix: Vec::new(),
        };
        assert_eq!(
            launch.claude_command(AppKind::Edit),
            "claude mcp add --scope user filament-edit -- '/opt/My Apps/filament-mcp' serve edit"
        );
        let flatpak = Launch {
            program: "flatpak".to_string(),
            prefix: vec!["run".to_string(), "dev.lorendb.FilamentMCP".to_string()],
        };
        assert_eq!(
            flatpak.claude_command(AppKind::Mail),
            "claude mcp add --scope user filament-mail -- flatpak run dev.lorendb.FilamentMCP serve mail"
        );
        let json: serde_json::Value =
            serde_json::from_str(&flatpak.json_config(AppKind::Mail)).unwrap();
        assert_eq!(json["mcpServers"]["filament-mail"]["command"], "flatpak");
        assert_eq!(
            json["mcpServers"]["filament-mail"]["args"],
            serde_json::json!(["run", "dev.lorendb.FilamentMCP", "serve", "mail"])
        );
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }
}
