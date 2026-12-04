//! The Hugo site plugin: activates automatically when a Hugo site directory or
//! a file inside one is opened, and stays completely invisible otherwise.
//!
//! Provides a right-hand sidebar with:
//! - Dev server (`hugo server -D`) start/stop, browser launch, one-shot build,
//!   and a collapsible output log.
//! - New content creation (section picker, title -> slug, optional page bundle,
//!   runs `hugo new content` with a built-in fallback when `hugo` is absent).
//! - Drafts list scanned from `content/` so unfinished posts are one click away.
//! - The document's TOML/YAML frontmatter inspector when the active document
//!   belongs to the Hugo site.

use super::file_ops::PanelInput;
use super::{ActiveInput, EditApp, PaletteAction, hugo_now};
use filament_ui::{
    ButtonVariant, FONT_MONO, FieldState, FilamentTheme, FlControl, FlField, Icon, InputKeyOutcome,
    StatusKind, TextBuffer, canonical_key, fl_button, fl_button_with_icon, fl_chip, fl_error_mark,
    fl_icon, fl_icon_button_untipped, fl_status_square, fl_tooltip, fl_yscroll_overlay,
};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{AnyElement, Context, CursorStyle, Div, FontWeight, div, prelude::*, px};
use md_core::{
    FrontmatterValue, HugoSite, HugoSiteInfo, content_relative_path, create_hugo_content_fallback,
    parse_hugo_server_url, scan_hugo_site,
};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

const MAX_LOG_LINES: usize = 80;

/// Palette actions contributed by the Hugo plugin (shown only when a Hugo site
/// is open).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HugoAction {
    ToggleServer,
    OpenInBrowser,
    BuildSite,
    NewContent,
    OpenConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ServerStatus {
    Stopped,
    Starting,
    Running(String),
    Error(String),
}

enum ServerEvent {
    Line(String),
    Url(String),
    Exited(Option<i32>),
}

/// Owns the running `hugo server` child process and kills it on drop.
struct RunningServer {
    site_root: PathBuf,
    child: Arc<Mutex<Option<Child>>>,
}

impl RunningServer {
    fn stop(&self) {
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) struct HugoPlugin {
    pub(super) site: Option<HugoSite>,
    pub(super) info: HugoSiteInfo,
    scan_generation: u64,

    server: Option<RunningServer>,
    pub(super) server_status: ServerStatus,
    pub(super) include_drafts: bool,
    pub(super) include_future: bool,
    pub(super) log: VecDeque<String>,
    pub(super) log_open: bool,
    pub(super) building: bool,

    pub(super) new_title: TextBuffer,
    pub(super) selected_section: String,
    pub(super) page_bundle: bool,
    pub(super) creating: bool,
    pub(super) new_error: Option<String>,
    pub(super) drafts_open: bool,
}

impl Default for HugoPlugin {
    fn default() -> Self {
        Self {
            site: None,
            info: HugoSiteInfo::default(),
            scan_generation: 0,
            server: None,
            server_status: ServerStatus::Stopped,
            include_drafts: true,
            include_future: false,
            log: VecDeque::new(),
            log_open: false,
            building: false,
            new_title: TextBuffer::new(),
            selected_section: "posts".to_string(),
            page_bundle: false,
            creating: false,
            new_error: None,
            drafts_open: true,
        }
    }
}

impl HugoPlugin {
    pub(super) fn is_running(&self) -> bool {
        self.server.is_some()
            && matches!(
                self.server_status,
                ServerStatus::Starting | ServerStatus::Running(_)
            )
    }

    pub(super) fn running_url(&self) -> Option<&str> {
        match &self.server_status {
            ServerStatus::Running(url) => Some(url.as_str()),
            _ => None,
        }
    }

    fn push_log(&mut self, line: String) {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return;
        }
        if self.log.len() >= MAX_LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(trimmed.to_string());
    }

    pub(super) fn stop_server(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
        }
        if matches!(
            self.server_status,
            ServerStatus::Starting | ServerStatus::Running(_)
        ) {
            self.server_status = ServerStatus::Stopped;
        }
    }
}

/// Spawns `hugo server` and streams its stdout/stderr lines through `tx`.
fn spawn_hugo_server(
    site_root: PathBuf,
    include_drafts: bool,
    include_future: bool,
    tx: mpsc::UnboundedSender<ServerEvent>,
) -> Result<RunningServer, std::io::Error> {
    let mut cmd = Command::new("hugo");
    cmd.arg("server")
        .current_dir(&site_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if include_drafts {
        cmd.arg("-D");
    }
    if include_future {
        cmd.arg("-F");
    }
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let child_arc = Arc::new(Mutex::new(Some(child)));

    if let Some(out) = stdout {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(url) = parse_hugo_server_url(&line) {
                    let _ = tx.unbounded_send(ServerEvent::Url(url));
                }
                let _ = tx.unbounded_send(ServerEvent::Line(line));
            }
        });
    }
    if let Some(err) = stderr {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(url) = parse_hugo_server_url(&line) {
                    let _ = tx.unbounded_send(ServerEvent::Url(url));
                }
                let _ = tx.unbounded_send(ServerEvent::Line(line));
            }
        });
    }

    // Waiter thread: reports exit once the child finishes.
    let waiter_child = Arc::clone(&child_arc);
    std::thread::spawn(move || {
        loop {
            let status = {
                let mut guard = match waiter_child.lock() {
                    Ok(g) => g,
                    Err(_) => break,
                };
                match guard.as_mut() {
                    Some(c) => match c.try_wait() {
                        Ok(Some(status)) => {
                            guard.take();
                            Some(status.code())
                        }
                        Ok(None) => None,
                        Err(_) => {
                            guard.take();
                            Some(None)
                        }
                    },
                    None => break,
                }
            };
            if let Some(code) = status {
                let _ = tx.unbounded_send(ServerEvent::Exited(code));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    });

    Ok(RunningServer {
        site_root,
        child: child_arc,
    })
}

/// Runs `hugo new content <rel_path>`, falling back to creating the file
/// directly with default TOML frontmatter when `hugo` is not installed.
fn create_content_on_disk(
    site: &HugoSite,
    rel_path: &str,
    title: &str,
    date: &str,
) -> Result<(PathBuf, bool), String> {
    let target = site.root.join("content").join(rel_path);
    if target.exists() {
        return Err(format!("“{rel_path}” already exists"));
    }

    match Command::new("hugo")
        .args(["new", "content", rel_path])
        .current_dir(&site.root)
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() && target.is_file() => Ok((target, true)),
        Ok(out) if out.status.success() => {
            // Some older Hugo versions expect `hugo new <rel_path>`.
            create_hugo_content_fallback(site, rel_path, title, date)
                .map(|p| (p, false))
                .map_err(|e| e.to_string())
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let msg = stderr
                .lines()
                .chain(stdout.lines())
                .find(|l| !l.trim().is_empty())
                .unwrap_or("hugo new content failed")
                .trim()
                .to_string();
            Err(msg)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            create_hugo_content_fallback(site, rel_path, title, date)
                .map(|p| (p, false))
                .map_err(|e| e.to_string())
        }
        Err(err) => Err(err.to_string()),
    }
}

/// Runs a one-shot `hugo` build in `site_root`.
fn run_hugo_build(site_root: &PathBuf, include_drafts: bool) -> Result<Vec<String>, Vec<String>> {
    let mut cmd = Command::new("hugo");
    cmd.current_dir(site_root).stdin(Stdio::null());
    if include_drafts {
        cmd.arg("-D");
    }
    match cmd.output() {
        Ok(out) => {
            let mut lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .chain(String::from_utf8_lossy(&out.stderr).lines())
                .map(str::trim_end)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect();
            if out.status.success() {
                Ok(lines)
            } else {
                if lines.is_empty() {
                    lines.push(format!("hugo exited with {}", out.status));
                }
                Err(lines)
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err(vec!["hugo was not found in PATH".to_string()])
        }
        Err(err) => Err(vec![err.to_string()]),
    }
}

impl EditApp {
    /// The Hugo site currently in scope: the active document's site, or the
    /// first workspace folder that belongs to a Hugo site.
    pub(super) fn active_hugo_site(&self) -> Option<HugoSite> {
        if let Some(ref site) = self.doc.hugo_site {
            return Some(site.clone());
        }
        self.roots.iter().find_map(|r| r.hugo_site.clone())
    }

    /// Synchronizes `self.hugo` with `active_hugo_site()`: activates or
    /// refreshes site metadata when entering a Hugo site, and tears down
    /// plugin state when leaving all Hugo sites.
    pub(super) fn sync_hugo_site(&mut self, cx: &mut Context<Self>) {
        let next = self.active_hugo_site();
        if self.hugo.site == next {
            return;
        }
        let changed_root =
            self.hugo.site.as_ref().map(|s| &s.root) != next.as_ref().map(|s| &s.root);
        if changed_root {
            if let Some(ref srv) = self.hugo.server
                && next.as_ref().is_none_or(|s| s.root != srv.site_root)
            {
                self.hugo.stop_server();
            }
            self.hugo.info = HugoSiteInfo::default();
            self.hugo.new_error = None;
            self.hugo.log.clear();
            self.hugo.log_open = false;
        }
        self.hugo.site = next.clone();
        match next {
            Some(_) => {
                self.refresh_hugo_site_info(cx);
            }
            None => {
                self.frontmatter_pane_open = false;
                if matches!(
                    self.active_input,
                    ActiveInput::FrontmatterField(_) | ActiveInput::Panel(PanelInput::HugoTitle)
                ) {
                    self.active_input = ActiveInput::Editor;
                }
            }
        }
    }

    /// Re-scans the active Hugo site's config, sections and drafts off the UI
    /// thread.
    pub(super) fn refresh_hugo_site_info(&mut self, cx: &mut Context<Self>) {
        let Some(site) = self.hugo.site.clone() else {
            return;
        };
        self.hugo.scan_generation += 1;
        let generation = self.hugo.scan_generation;
        let root = site.root.clone();
        cx.spawn(async move |this, cx| {
            let info = cx
                .background_executor()
                .spawn(async move { scan_hugo_site(&site) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.hugo.scan_generation != generation
                    || this.hugo.site.as_ref().map(|s| &s.root) != Some(&root)
                {
                    return;
                }
                let prev_empty = this.hugo.info.sections.is_empty();
                this.hugo.info = info;
                if prev_empty && !this.hugo.info.sections.is_empty() {
                    if let Some(preferred) = this
                        .hugo
                        .info
                        .sections
                        .iter()
                        .find(|s| matches!(s.as_str(), "posts" | "blog" | "post"))
                    {
                        this.hugo.selected_section = preferred.clone();
                    } else {
                        this.hugo.selected_section = this.hugo.info.sections[0].clone();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn run_hugo_action(&mut self, action: HugoAction, cx: &mut Context<Self>) {
        if self.active_hugo_site().is_none() {
            return;
        }
        match action {
            HugoAction::ToggleServer => {
                if self.hugo.is_running() {
                    self.stop_hugo_server(cx);
                } else {
                    self.start_hugo_server(cx);
                }
            }
            HugoAction::OpenInBrowser => self.open_hugo_in_browser(cx),
            HugoAction::BuildSite => self.build_hugo_site(cx),
            HugoAction::NewContent => {
                self.frontmatter_pane_open = true;
                self.active_input = ActiveInput::Panel(PanelInput::HugoTitle);
                cx.notify();
            }
            HugoAction::OpenConfig => {
                if let Some(site) = self.active_hugo_site() {
                    self.open_path(site.config_file, cx);
                }
            }
        }
    }

    pub(super) fn start_hugo_server(&mut self, cx: &mut Context<Self>) {
        let Some(site) = self.active_hugo_site() else {
            return;
        };
        self.hugo.stop_server();
        self.hugo.log.clear();
        self.hugo.server_status = ServerStatus::Starting;

        let (tx, mut rx) = mpsc::unbounded();
        match spawn_hugo_server(
            site.root.clone(),
            self.hugo.include_drafts,
            self.hugo.include_future,
            tx,
        ) {
            Ok(server) => {
                self.hugo.server = Some(server);
                self.set_notice(format!("Starting Hugo dev server for {}…", site.name), cx);
                let site_root = site.root.clone();
                cx.spawn(async move |this, cx| {
                    while let Some(ev) = rx.next().await {
                        let keep_going = this
                            .update(cx, |this, cx| {
                                // Ignore events from an older server instance.
                                if this.hugo.site.as_ref().map(|s| &s.root) != Some(&site_root) {
                                    return false;
                                }
                                match ev {
                                    ServerEvent::Line(line) => {
                                        this.hugo.push_log(line);
                                    }
                                    ServerEvent::Url(url) => {
                                        this.hugo.server_status =
                                            ServerStatus::Running(url.clone());
                                        this.set_notice(
                                            format!("Hugo server running at {url}"),
                                            cx,
                                        );
                                    }
                                    ServerEvent::Exited(code) => {
                                        this.hugo.server = None;
                                        match code {
                                            Some(0) | None => {
                                                if !matches!(
                                                    this.hugo.server_status,
                                                    ServerStatus::Stopped
                                                ) {
                                                    this.hugo.server_status = ServerStatus::Stopped;
                                                }
                                            }
                                            Some(c) => {
                                                this.hugo.server_status = ServerStatus::Error(
                                                    format!("Exited with status {c}"),
                                                );
                                                this.hugo.log_open = true;
                                                this.set_notice(
                                                    format!("Hugo server stopped (exit {c})"),
                                                    cx,
                                                );
                                            }
                                        }
                                        cx.notify();
                                        return false;
                                    }
                                }
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(err) => {
                let msg = if err.kind() == std::io::ErrorKind::NotFound {
                    "hugo was not found in PATH".to_string()
                } else {
                    err.to_string()
                };
                self.hugo.server_status = ServerStatus::Error(msg.clone());
                self.hugo.push_log(msg.clone());
                self.hugo.log_open = true;
                self.set_notice(format!("Could not start Hugo server: {msg}"), cx);
            }
        }
        cx.notify();
    }

    pub(super) fn stop_hugo_server(&mut self, cx: &mut Context<Self>) {
        self.hugo.stop_server();
        self.hugo.server_status = ServerStatus::Stopped;
        self.set_notice("Stopped Hugo dev server", cx);
        cx.notify();
    }

    pub(super) fn open_hugo_in_browser(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = self.hugo.running_url().map(str::to_string) {
            cx.open_url(&url);
            self.set_notice(format!("Opening {url}"), cx);
        } else {
            self.set_notice("Start the Hugo dev server first", cx);
        }
    }

    pub(super) fn build_hugo_site(&mut self, cx: &mut Context<Self>) {
        let Some(site) = self.active_hugo_site() else {
            return;
        };
        if self.hugo.building {
            return;
        }
        self.hugo.building = true;
        let site_root = site.root.clone();
        let include_drafts = self.hugo.include_drafts;
        self.set_notice(format!("Building {}…", site.name), cx);
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { run_hugo_build(&site_root, include_drafts) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.hugo.building = false;
                match res {
                    Ok(lines) => {
                        for line in lines {
                            this.hugo.push_log(line);
                        }
                        this.set_notice("Hugo site built", cx);
                    }
                    Err(lines) => {
                        let first = lines
                            .first()
                            .cloned()
                            .unwrap_or_else(|| "Hugo build failed".to_string());
                        for line in lines {
                            this.hugo.push_log(line);
                        }
                        this.hugo.log_open = true;
                        this.set_notice(format!("Build failed: {first}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn create_hugo_content(&mut self, cx: &mut Context<Self>) {
        let Some(site) = self.active_hugo_site() else {
            return;
        };
        if self.hugo.creating {
            return;
        }
        let title = self.hugo.new_title.as_str().trim().to_string();
        if title.is_empty() {
            self.hugo.new_error = Some("Enter a title for the new content".to_string());
            cx.notify();
            return;
        }
        let rel_path =
            content_relative_path(&self.hugo.selected_section, &title, self.hugo.page_bundle);
        let date = hugo_now();
        self.hugo.creating = true;
        self.hugo.new_error = None;
        cx.notify();

        let rel_for_task = rel_path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { create_content_on_disk(&site, &rel_for_task, &title, &date) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.hugo.creating = false;
                match res {
                    Ok((path, used_cli)) => {
                        this.hugo.new_title.clear();
                        this.hugo.new_error = None;
                        this.active_input = ActiveInput::Editor;
                        this.rescan_roots_holding(&path, cx);
                        this.open_path(path, cx);
                        this.refresh_hugo_site_info(cx);
                        let suffix = if used_cli { "" } else { " (default template)" };
                        this.set_notice(format!("Created {rel_path}{suffix}"), cx);
                    }
                    Err(err) => {
                        this.hugo.new_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Keystrokes while typing in the Hugo "New content" title input.
    pub(super) fn hugo_title_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let key = canonical_key(&ks.key);
        match key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.active_input = ActiveInput::Editor;
                self.hugo.new_error = None;
                cx.notify();
                return true;
            }
            "enter" => {
                cx.stop_propagation();
                self.create_hugo_content(cx);
                return true;
            }
            _ => {}
        }
        let before = self.hugo.new_title.as_str().to_owned();
        if self.hugo.new_title.handle_keystroke(ks, false, false, cx) == InputKeyOutcome::Ignored {
            return false;
        }
        cx.stop_propagation();
        if self.hugo.new_title.as_str() != before {
            self.hugo.new_error = None;
        }
        cx.notify();
        true
    }

    /// Renders the right-hand Hugo sidebar (only called when a Hugo site is
    /// active and the pane is open).
    pub(super) fn render_hugo_pane(
        &self,
        site: &HugoSite,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut body = div()
            .id("fm-scroll")
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(14.0))
            .pb(px(28.0));

        let site_label = self
            .hugo
            .info
            .title
            .as_deref()
            .unwrap_or(&site.name)
            .to_string();

        let config_path = site.config_file.clone();
        let config_name = site
            .config_file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("hugo.toml")
            .to_string();

        // ── Header ──────────────────────────────────────────────────────────
        body = body
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.sz(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.mute)
                            .child("HUGO SITE"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                fl_icon_button_untipped(
                                    "hugo-open-config",
                                    Icon::Settings,
                                    ButtonVariant::Ghost,
                                    None,
                                    theme,
                                )
                                .tooltip(fl_tooltip(format!("Open {config_name}"), None, theme))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.open_path(config_path.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                fl_icon_button_untipped(
                                    "fm-pane-close",
                                    Icon::Close,
                                    ButtonVariant::Ghost,
                                    None,
                                    theme,
                                )
                                .tooltip(fl_tooltip(
                                    "Close Hugo panel",
                                    Some("Ctrl+Shift+M".into()),
                                    theme,
                                ))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.run_palette_action(
                                            PaletteAction::ToggleFrontmatterPane,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(fl_chip(format!("Hugo · {site_label}"), true, theme))
                    .when(self.hugo.info.total_pages > 0, |d| {
                        d.child(fl_chip(
                            format!(
                                "{} {}",
                                self.hugo.info.total_pages,
                                if self.hugo.info.total_pages == 1 {
                                    "page"
                                } else {
                                    "pages"
                                }
                            ),
                            false,
                            theme,
                        ))
                    }),
            );

        // ── Dev server & build ──────────────────────────────────────────────
        body = body
            .child(div().w_full().h(px(1.0)).bg(theme.line))
            .child(self.render_hugo_server_section(theme, cx));

        // ── New content ─────────────────────────────────────────────────────
        body = body
            .child(div().w_full().h(px(1.0)).bg(theme.line))
            .child(self.render_hugo_new_content_section(theme, cx));

        // ── Drafts ──────────────────────────────────────────────────────────
        if !self.hugo.info.drafts.is_empty() {
            body = body
                .child(div().w_full().h(px(1.0)).bg(theme.line))
                .child(self.render_hugo_drafts_section(theme, cx));
        }

        // ── Frontmatter inspector (only when active doc is in the Hugo site) ─
        if self.doc.in_hugo_site() {
            body = body
                .child(div().w_full().h(px(1.0)).bg(theme.line))
                .child(self.render_frontmatter_section(theme, cx));
        }

        div()
            .w(theme.sp(296.0))
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .flex_shrink_0()
            .bg(theme.surf)
            .border_l_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .child(fl_yscroll_overlay(&self.frontmatter_scroll, theme, "fm-sb", body).flex_1())
            .into_any_element()
    }

    fn render_hugo_server_section(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let running = self.hugo.is_running();
        let (status_kind, status_text) = match &self.hugo.server_status {
            ServerStatus::Stopped => (StatusKind::Idle, "Stopped".to_string()),
            ServerStatus::Starting => (StatusKind::Warning, "Starting…".to_string()),
            ServerStatus::Running(url) => (StatusKind::Active, url.clone()),
            ServerStatus::Error(err) => (StatusKind::Error, err.clone()),
        };

        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.sz(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.mute)
                            .child("DEV SERVER"),
                    )
                    .when(!self.hugo.log.is_empty(), |d| {
                        d.child(
                            div()
                                .id("hugo-toggle-log")
                                .cursor_pointer()
                                .font_family(FONT_MONO)
                                .text_size(theme.sz(11.0))
                                .text_color(theme.sig)
                                .fl_focusable(theme)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hugo.log_open = !this.hugo.log_open;
                                    cx.notify();
                                }))
                                .child(if self.hugo.log_open {
                                    "Hide log"
                                } else {
                                    "Show log"
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(fl_status_square(status_kind, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(11.5))
                            .text_color(if running { theme.ink } else { theme.mute })
                            .truncate()
                            .child(status_text),
                    ),
            );

        // Action row: Start/Stop + Open in browser / Build
        let mut actions = div().flex().flex_row().flex_wrap().gap(px(6.0));
        if running {
            actions = actions.child(
                fl_button(
                    "hugo-srv-stop",
                    "Stop",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.stop_hugo_server(cx))),
            );
            if self.hugo.running_url().is_some() {
                actions = actions.child(
                    fl_button_with_icon(
                        "hugo-srv-open",
                        Icon::ExternalLink,
                        "Open",
                        None,
                        ButtonVariant::Signal,
                        theme,
                    )
                    .tooltip(fl_tooltip("Open preview in browser", None, theme))
                    .on_click(cx.listener(|this, _, _, cx| this.open_hugo_in_browser(cx))),
                );
            }
        } else {
            actions = actions.child(
                fl_button(
                    "hugo-srv-start",
                    "Start server",
                    None,
                    ButtonVariant::Signal,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.start_hugo_server(cx))),
            );
        }
        actions = actions.child(
            fl_button(
                "hugo-build",
                if self.hugo.building {
                    "Building…"
                } else {
                    "Build"
                },
                None,
                ButtonVariant::Secondary,
                theme,
            )
            .fl_disabled(self.hugo.building)
            .tooltip(fl_tooltip("Run hugo to verify the build", None, theme))
            .on_click(cx.listener(|this, _, _, cx| this.build_hugo_site(cx))),
        );
        section = section.child(actions);

        // Flags row: Drafts (-D) and Future (-F)
        let drafts_on = self.hugo.include_drafts;
        let future_on = self.hugo.include_future;
        section = section.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("hugo-flag-drafts")
                        .px(px(7.0))
                        .py(px(3.0))
                        .bg(theme.bg)
                        .border_1()
                        .border_color(if drafts_on { theme.sig } else { theme.line2 })
                        .font_family(FONT_MONO)
                        .text_size(theme.sz(11.0))
                        .text_color(if drafts_on { theme.ink } else { theme.mute })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.hover))
                        .fl_focusable(theme)
                        .tooltip(fl_tooltip("Include drafts (-D)", None, theme))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hugo.include_drafts = !this.hugo.include_drafts;
                            cx.notify();
                        }))
                        .child(if drafts_on {
                            "✓ Drafts (-D)"
                        } else {
                            "Drafts (-D)"
                        }),
                )
                .child(
                    div()
                        .id("hugo-flag-future")
                        .px(px(7.0))
                        .py(px(3.0))
                        .bg(theme.bg)
                        .border_1()
                        .border_color(if future_on { theme.sig } else { theme.line2 })
                        .font_family(FONT_MONO)
                        .text_size(theme.sz(11.0))
                        .text_color(if future_on { theme.ink } else { theme.mute })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.hover))
                        .fl_focusable(theme)
                        .tooltip(fl_tooltip("Include future-dated posts (-F)", None, theme))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hugo.include_future = !this.hugo.include_future;
                            cx.notify();
                        }))
                        .child(if future_on {
                            "✓ Future (-F)"
                        } else {
                            "Future (-F)"
                        }),
                ),
        );

        // Collapsible output log
        if self.hugo.log_open && !self.hugo.log.is_empty() {
            let mut log_box = div()
                .w_full()
                .p(px(8.0))
                .bg(theme.bg)
                .border_1()
                .border_color(theme.line)
                .flex()
                .flex_col()
                .gap(px(2.0));
            let skip = self.hugo.log.len().saturating_sub(14);
            for line in self.hugo.log.iter().skip(skip) {
                log_box = log_box.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(theme.sz(10.5))
                        .text_color(theme.mute)
                        .child(line.clone()),
                );
            }
            section = section.child(log_box);
        }

        section
    }

    fn render_hugo_new_content_section(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let input = ActiveInput::Panel(PanelInput::HugoTitle);
        let is_focused = self.active_input == input;

        // Section chips: detected sections (or "posts" if none yet) + root.
        let mut choices: Vec<(String, String)> = if self.hugo.info.sections.is_empty() {
            vec![("posts".to_string(), "posts".to_string())]
        } else {
            self.hugo
                .info
                .sections
                .iter()
                .map(|s| (s.clone(), s.clone()))
                .collect()
        };
        choices.push(("root".to_string(), String::new()));

        let mut section_row = div().flex().flex_row().flex_wrap().gap(px(4.0));
        for (idx, (label, val)) in choices.into_iter().enumerate() {
            let active = self.hugo.selected_section == val;
            let next_val = val.clone();
            section_row = section_row.child(
                div()
                    .id(("hugo-sec", idx))
                    .px(px(7.0))
                    .py(px(3.0))
                    .bg(if active { theme.selected } else { theme.bg })
                    .border_1()
                    .border_color(if active { theme.sig } else { theme.line2 })
                    .font_family(FONT_MONO)
                    .text_size(theme.sz(11.0))
                    .text_color(if active { theme.ink } else { theme.mute })
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.ink))
                    .fl_focusable(theme)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hugo.selected_section = next_val.clone();
                        this.hugo.new_error = None;
                        cx.notify();
                    }))
                    .child(label),
            );
        }

        let title_str = self.hugo.new_title.as_str().trim();
        let preview_path = if title_str.is_empty() {
            None
        } else {
            Some(format!(
                "content/{}",
                content_relative_path(
                    &self.hugo.selected_section,
                    title_str,
                    self.hugo.page_bundle
                )
            ))
        };

        let title_field = div()
            .w_full()
            .px(px(8.0))
            .py(px(6.0))
            .bg(theme.bg)
            .fl_field_edge(
                FieldState::focused(is_focused).error(self.hugo.new_error.is_some()),
                theme,
            )
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .cursor(CursorStyle::IBeam)
            .map(|d| self.field_mouse_handlers(d, input, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.hugo.new_title.render_content(
                        "Post title…",
                        is_focused,
                        false,
                        false,
                        12.5,
                        18.0,
                        theme,
                    )),
            )
            .when(self.hugo.new_error.is_some(), |d| {
                d.child(fl_error_mark(theme))
            });

        let bundle = self.hugo.page_bundle;
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(theme.sz(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.mute)
                    .child("NEW CONTENT"),
            )
            .child(section_row)
            .child(title_field)
            .when_some(preview_path, |d, path| {
                d.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(theme.sz(10.5))
                        .text_color(theme.mute)
                        .truncate()
                        .child(path),
                )
            })
            .when_some(self.hugo.new_error.clone(), |d, err| {
                d.child(
                    div()
                        .text_size(theme.sz(11.5))
                        .text_color(theme.danger)
                        .child(err),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("hugo-bundle-toggle")
                            .px(px(7.0))
                            .py(px(3.0))
                            .bg(theme.bg)
                            .border_1()
                            .border_color(if bundle { theme.sig } else { theme.line2 })
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(11.0))
                            .text_color(if bundle { theme.ink } else { theme.mute })
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .fl_focusable(theme)
                            .tooltip(fl_tooltip(
                                "Create as a page bundle (slug/index.md)",
                                None,
                                theme,
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hugo.page_bundle = !this.hugo.page_bundle;
                                cx.notify();
                            }))
                            .child(if bundle {
                                "✓ Page bundle"
                            } else {
                                "Page bundle"
                            }),
                    )
                    .child(
                        fl_button_with_icon(
                            "hugo-create-btn",
                            Icon::Plus,
                            if self.hugo.creating {
                                "Creating…"
                            } else {
                                "Create"
                            },
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .fl_disabled(self.hugo.creating)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.create_hugo_content(cx);
                        })),
                    ),
            )
    }

    fn render_hugo_drafts_section(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let count = self.hugo.info.drafts.len();
        let open = self.hugo.drafts_open;
        let mut section = div().flex().flex_col().gap(px(6.0)).child(
            div()
                .id("hugo-drafts-header")
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .fl_focusable(theme)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hugo.drafts_open = !this.hugo.drafts_open;
                    cx.notify();
                }))
                .child(
                    div()
                        .text_size(theme.sz(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.mute)
                        .child(format!("DRAFTS · {count}")),
                )
                .child(fl_icon(
                    if open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    12.0,
                    theme.mute,
                )),
        );

        if open {
            let mut list = div().flex().flex_col().gap(px(2.0));
            for (idx, item) in self.hugo.info.drafts.iter().enumerate() {
                let path = item.path.clone();
                let is_active = self.doc.path.as_deref() == Some(item.path.as_path());
                list = list.child(
                    div()
                        .id(("hugo-draft", idx))
                        .w_full()
                        .px(px(8.0))
                        .py(px(5.0))
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .cursor_pointer()
                        .when(is_active, |d| {
                            d.bg(theme.selected).border_l_2().border_color(theme.sig)
                        })
                        .hover(|s| {
                            s.bg(if is_active {
                                theme.selected
                            } else {
                                theme.hover
                            })
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.focus_handle);
                            this.active_input = ActiveInput::Editor;
                            this.open_path(path.clone(), cx);
                        }))
                        .child(
                            div()
                                .text_size(theme.sz(12.5))
                                .text_color(if is_active { theme.ink } else { theme.mute })
                                .font_weight(if is_active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .truncate()
                                .child(item.title.clone()),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(theme.sz(10.5))
                                .text_color(theme.mute)
                                .truncate()
                                .child(item.rel_path.clone()),
                        ),
                );
            }
            section = section.child(list);
        }

        section
    }

    /// Renders the FRONTMATTER section inside the Hugo sidebar for the active
    /// document.
    fn render_frontmatter_section(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Div {
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(theme.sz(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.mute)
                    .child("FRONTMATTER"),
            );
        if let Some(ref fm) = self.doc.editor.doc.frontmatter {
            header = header.child(fl_chip(fm.format.label(), false, theme));
        }

        let mut section = div().flex().flex_col().gap(px(10.0)).child(header);

        if let Some(ref fm) = self.doc.editor.doc.frontmatter {
            // Inline collapse toggle button
            section = section.child(
                div()
                    .id("fm-toggle-inline")
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .bg(theme.bg)
                    .border_1()
                    .border_color(theme.line2)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.ink).bg(theme.hover))
                    .fl_focusable(theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run_palette_action(PaletteAction::ToggleFrontmatterCollapse, cx);
                    }))
                    .child(
                        div()
                            .text_size(theme.sz(12.0))
                            .text_color(theme.mute)
                            .child(if self.doc.frontmatter_collapsed {
                                "Inline block: Collapsed"
                            } else {
                                "Inline block: Expanded"
                            }),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(11.0))
                            .text_color(theme.sig)
                            .child(if self.doc.frontmatter_collapsed {
                                "Expand"
                            } else {
                                "Collapse"
                            }),
                    ),
            );

            // Render each parsed frontmatter field
            for (idx, field) in fm.fields.iter().enumerate() {
                let is_focused = self.active_input == ActiveInput::FrontmatterField(idx);
                let label = div()
                    .font_family(FONT_MONO)
                    .text_size(theme.sz(11.0))
                    .text_color(if is_focused { theme.sig } else { theme.mute })
                    .child(field.key.clone());

                match &field.value {
                    FrontmatterValue::Bool(val) => {
                        let val = *val;
                        section = section.child(
                            div()
                                .id(("fm-bool", idx))
                                .w_full()
                                .px(px(10.0))
                                .py(px(8.0))
                                .bg(theme.bg)
                                .border_1()
                                .border_color(if val { theme.sig } else { theme.line2 })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.hover))
                                .fl_focusable(theme)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_fm_bool(idx, cx);
                                }))
                                .child(label)
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(theme.sz(11.5))
                                                .text_color(if val {
                                                    theme.sig
                                                } else {
                                                    theme.mute
                                                })
                                                .child(if val { "true" } else { "false" }),
                                        )
                                        .child(fl_status_square(
                                            if val {
                                                StatusKind::Warning
                                            } else {
                                                StatusKind::Idle
                                            },
                                            theme,
                                        )),
                                ),
                        );
                    }
                    FrontmatterValue::Text(_) => {
                        if let Some((_, buf)) = self.fm_buffers.get(idx) {
                            section = section.child(
                                div().flex().flex_col().gap(px(4.0)).child(label).child(
                                    self.fm_field_input(idx, buf, "empty", theme, cx).w_full(),
                                ),
                            );
                        }
                    }
                    FrontmatterValue::Date(_) => {
                        if let Some((_, buf)) = self.fm_buffers.get(idx) {
                            let now_button = fl_button(
                                ("fm-date-now", idx),
                                "Now",
                                None,
                                ButtonVariant::Secondary,
                                theme,
                            )
                            .tooltip(fl_tooltip("Set to the current date and time", None, theme))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.set_fm_date_now(idx, cx);
                                },
                            ));
                            section = section.child(
                                div().flex().flex_col().gap(px(4.0)).child(label).child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(px(6.0))
                                        .child(
                                            self.fm_field_input(idx, buf, "YYYY-MM-DD", theme, cx)
                                                .flex_1()
                                                .min_w_0(),
                                        )
                                        .child(now_button),
                                ),
                            );
                        }
                    }
                    FrontmatterValue::List(items) => {
                        if let Some((_, buf)) = self.fm_buffers.get(idx) {
                            let mut chips = div().flex().flex_row().flex_wrap().gap(px(4.0));
                            for item in items {
                                chips = chips.child(fl_chip(item.clone(), false, theme));
                            }
                            section = section.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(label)
                                    .child(
                                        self.fm_field_input(
                                            idx,
                                            buf,
                                            "comma, separated",
                                            theme,
                                            cx,
                                        )
                                        .w_full(),
                                    )
                                    .when(!items.is_empty(), |d| d.child(chips)),
                            );
                        }
                    }
                }
            }

            // Quick-add buttons for common Hugo fields not yet present
            let suggestions: [(&'static str, FrontmatterValue); 6] = [
                ("date", FrontmatterValue::Date(String::new())),
                ("description", FrontmatterValue::Text(String::new())),
                ("tags", FrontmatterValue::List(Vec::new())),
                ("categories", FrontmatterValue::List(Vec::new())),
                ("draft", FrontmatterValue::Bool(true)),
                ("slug", FrontmatterValue::Text(String::new())),
            ];
            let missing: Vec<(&'static str, FrontmatterValue)> = suggestions
                .into_iter()
                .filter(|(k, _)| fm.get(k).is_none())
                .collect();
            if !missing.is_empty() {
                let mut add_row = div().flex().flex_row().flex_wrap().gap(px(4.0));
                for (add_idx, (k, v)) in missing.into_iter().enumerate() {
                    add_row = add_row.child(
                        div()
                            .id(("fm-add", add_idx))
                            .px(px(7.0))
                            .py(px(3.0))
                            .bg(theme.bg)
                            .border_1()
                            .border_color(theme.line2)
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(11.0))
                            .text_color(theme.mute)
                            .cursor_pointer()
                            .hover(|s| s.border_color(theme.ink).text_color(theme.ink))
                            .fl_focusable(theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let value = match v {
                                    FrontmatterValue::Date(_) => FrontmatterValue::Date(hugo_now()),
                                    _ => v.clone(),
                                };
                                this.add_fm_field(k, value, cx);
                            }))
                            .child(format!("+ {k}")),
                    );
                }
                section = section
                    .child(
                        div()
                            .text_size(theme.sz(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.mute)
                            .child("ADD FIELD"),
                    )
                    .child(add_row);
            }
        } else {
            section = section
                .child(
                    div()
                        .text_size(theme.sz(12.5))
                        .text_color(theme.mute)
                        .child(
                            "No TOML (+++) or YAML (---) frontmatter block at the top of this document.",
                        ),
                )
                .child(
                    fl_button(
                        "btn-add-hugo-fm",
                        "Add Hugo Frontmatter",
                        None,
                        ButtonVariant::Signal,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.insert_default_frontmatter(cx);
                    })),
                );
        }

        section
    }
}
