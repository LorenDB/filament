//! The Activity page: what agents asked Filament's tools for, newest first,
//! read from the log the servers write (`crate::activity`).
//!
//! The page polls the log's files about once a second and reads them again,
//! off the UI thread, only when one changed.

use super::{McpApp, section_label, switch};
use crate::activity::{self, Entry, SHOWN};
use crate::apps::AppKind;
use crate::locate::{self, Env};
use crate::server::Stamp;
use filament_ui::{
    ButtonVariant, FONT_MONO, FilamentTheme, SCROLLBAR_SIZE, StatusKind, fl_button, fl_scrollbar,
    fl_status_square,
};
use gpui::{
    AnyElement, Context, Div, FontWeight, SharedString, Task, UniformListScrollHandle, div,
    prelude::*, px, uniform_list,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How often the log's files are checked for changes.
const POLL: Duration = Duration::from_secs(1);
const ROW_HEIGHT: f32 = 54.0;

/// Which requests the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    App(AppKind),
}

impl Filter {
    fn matches(self, entry: &Entry) -> bool {
        match self {
            Self::All => true,
            Self::App(app) => entry.app == app.id(),
        }
    }
}

pub struct ActivityState {
    /// The Activity page is the one showing, rather than an app's.
    pub open: bool,
    /// The logs the page reads: this install's, then any other install's.
    sources: Vec<PathBuf>,
    /// The newest entries, newest first.
    entries: Arc<Vec<Entry>>,
    filter: Filter,
    /// "Clear activity…" was pressed and awaits an answer.
    confirm_clear: bool,
    scroll: UniformListScrollHandle,
    poll: Option<Task<()>>,
}

/// The logs to show: this install's, which the servers this window sets up
/// write, and the other install's (a host install and the Flatpak each keep
/// their own state folder), which the window can read but not always clear.
pub fn log_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = activity::default_path().into_iter().collect();
    for install in Env::current().installs(locate::MCP_APP_ID, "filamentmcp") {
        let path = install.state.join("activity.jsonl");
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

impl ActivityState {
    pub fn new(sources: Vec<PathBuf>) -> Self {
        Self {
            open: false,
            sources,
            entries: Arc::new(Vec::new()),
            filter: Filter::All,
            confirm_clear: false,
            scroll: UniformListScrollHandle::new(),
            poll: None,
        }
    }

    /// The number of entries, for the rail.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

impl McpApp {
    /// Starts watching the log files.
    pub(super) fn start_activity_poll(&mut self, cx: &mut Context<Self>) {
        let sources = self.activity.sources.clone();
        self.activity.poll = Some(cx.spawn(async move |this, cx| {
            let mut last: Option<Vec<Stamp>> = None;
            loop {
                let paths = sources.clone();
                let before = last.clone();
                let update = cx
                    .background_executor()
                    .spawn(async move {
                        let now = activity::stamps(&paths);
                        (before.as_ref() != Some(&now))
                            .then(|| (now, activity::read(&paths, SHOWN)))
                    })
                    .await;
                if let Some((stamps, entries)) = update {
                    last = Some(stamps);
                    let shown = this.update(cx, |this, cx| {
                        this.activity.entries = Arc::new(entries);
                        cx.notify();
                    });
                    if shown.is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    pub(super) fn show_activity(&mut self, cx: &mut Context<Self>) {
        if !self.activity.open {
            self.activity.open = true;
            cx.notify();
        }
    }

    fn set_activity_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.activity.filter = filter;
        self.activity
            .scroll
            .scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    /// Escape on the Activity page withdraws the question about clearing.
    pub(super) fn cancel_clear_activity(&mut self, cx: &mut Context<Self>) -> bool {
        let asked = std::mem::take(&mut self.activity.confirm_clear);
        if asked {
            cx.notify();
        }
        asked
    }

    fn clear_activity(&mut self, cx: &mut Context<Self>) {
        self.activity.confirm_clear = false;
        let sources = self.activity.sources.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { activity::clear(&sources) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.activity.entries = Arc::new(Vec::new());
                        this.show_notice("Cleared the activity log", cx);
                    }
                    Err(err) => {
                        this.show_notice(format!("Could not clear all of the log: {err}"), cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The rail's "Activity" entry, with its label.
    pub(super) fn render_activity_rail(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = self.activity.open;
        let on = self.config_error.is_none() && self.config.activity_log;
        let detail = match (on, self.activity.len()) {
            (false, _) => "Off".to_string(),
            (true, 0) => "On".to_string(),
            (true, n) if n >= SHOWN => format!("{SHOWN}+"),
            (true, n) => n.to_string(),
        };
        div()
            .flex()
            .flex_col()
            .child(section_label("HISTORY", theme).px(px(14.0)).pt(px(12.0)))
            .child(
                div()
                    .id("rail-activity")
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
                    .on_click(cx.listener(|this, _, _, cx| this.show_activity(cx)))
                    .child(fl_status_square(
                        if on {
                            StatusKind::Active
                        } else {
                            StatusKind::Idle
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
                            .child("Activity"),
                    )
                    .child(
                        div()
                            .text_size(theme.sz(11.5))
                            .text_color(theme.mute)
                            .child(detail),
                    ),
            )
    }

    pub(super) fn render_activity_page(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on = self.config_error.is_none() && self.config.activity_log;
        let entries = self.activity.entries.clone();
        let filter = self.activity.filter;
        let visible: Arc<Vec<usize>> = Arc::new(
            entries
                .iter()
                .enumerate()
                .filter(|(_, e)| filter.matches(e))
                .map(|(i, _)| i)
                .collect(),
        );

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
                            .child("Activity"),
                    )
                    .child(
                        div()
                            .text_size(theme.sz(13.0))
                            .line_height(theme.sz(19.0))
                            .text_color(theme.mute)
                            .child(
                                "What AI agents asked Filament's tools for, newest first: the \
                                 tool, a short summary of its arguments and how it went, never \
                                 what came back. Turning the log off keeps what is listed.",
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(theme.sz(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink)
                            .child("Keep an activity log"),
                    )
                    .child(switch("set-activity-log", on, theme).on_click(cx.listener(
                        |this, _, _, cx| this.change(cx, |c| c.activity_log = !c.activity_log),
                    ))),
            );

        let chip = |id: &'static str, label: &'static str, this: Filter| {
            fl_button(
                id,
                label,
                None,
                if filter == this {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                },
                theme,
            )
            .on_click(cx.listener(move |app, _, _, cx| app.set_activity_filter(this, cx)))
        };
        let clear: AnyElement = if self.activity.confirm_clear {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(theme.sz(12.5))
                        .text_color(theme.ink)
                        .child("Delete all activity?"),
                )
                .child(
                    fl_button(
                        "clear-activity-yes",
                        "Delete",
                        None,
                        ButtonVariant::Danger,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.clear_activity(cx))),
                )
                .child(
                    fl_button(
                        "clear-activity-no",
                        "Cancel",
                        Some("Esc".into()),
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_clear_activity(cx);
                    })),
                )
                .into_any_element()
        } else {
            fl_button(
                "clear-activity",
                "Clear activity…",
                None,
                ButtonVariant::Secondary,
                theme,
            )
            .when(entries.is_empty(), |b| b.opacity(0.5))
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.activity.entries.is_empty() {
                    this.activity.confirm_clear = true;
                    cx.notify();
                }
            }))
            .into_any_element()
        };
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(chip("activity-all", "All", Filter::All))
                    .child(chip("activity-mail", "Mail", Filter::App(AppKind::Mail)))
                    .child(chip("activity-edit", "Edit", Filter::App(AppKind::Edit)))
                    .child(
                        div()
                            .pl(px(6.0))
                            .text_size(theme.sz(12.0))
                            .text_color(theme.mute)
                            .child(if entries.len() >= SHOWN {
                                format!("newest {SHOWN}")
                            } else {
                                format!("{} shown", visible.len())
                            }),
                    ),
            )
            .child(clear);

        let list: AnyElement = if visible.is_empty() {
            self.render_activity_empty(theme, filter, on, entries.is_empty())
                .into_any_element()
        } else {
            let theme_row = *theme;
            let rows = visible.clone();
            let all = entries.clone();
            let mut list = uniform_list(
                "activity-list",
                visible.len(),
                cx.processor(move |_, range: std::ops::Range<usize>, _, _| {
                    let now = chrono::Local::now();
                    range
                        .map(|ix| render_row(ix, &all[rows[ix]], &now, &theme_row))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(self.activity.scroll.clone())
            .flex_1()
            .min_h_0()
            .w_full();
            list.style().scrollbar_width = Some(px(SCROLLBAR_SIZE).into());
            let handle = self.activity.scroll.0.borrow().base_handle.clone();
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(list)
                .child(fl_scrollbar("activity-sb", &handle, theme))
                .into_any_element()
        };

        div()
            .id("activity-page")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(px(32.0))
            .pt(px(24.0))
            .pb(px(16.0))
            .gap(px(14.0))
            .child(header)
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .bg(theme.surf)
                    .border_1()
                    .border_color(theme.line)
                    .child(list),
            )
            .into_any_element()
    }

    fn render_activity_empty(
        &self,
        theme: &FilamentTheme,
        filter: Filter,
        on: bool,
        nothing_at_all: bool,
    ) -> Div {
        let (title, detail) = match (nothing_at_all, filter) {
            (true, _) => (
                "No activity yet".to_string(),
                format!(
                    "When an AI agent uses Filament's tools, each request appears here. Stored \
                     only on this computer.{}",
                    if on { "" } else { " The log is turned off." }
                ),
            ),
            (false, Filter::App(app)) => (
                format!("No requests to {} yet", app.title()),
                "Choose All to see the requests to every app.".to_string(),
            ),
            (false, Filter::All) => (String::new(), String::new()),
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .px(px(32.0))
            .child(
                div()
                    .text_size(theme.sz(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.ink)
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(420.0))
                    .text_center()
                    .text_size(theme.sz(12.5))
                    .line_height(theme.sz(18.0))
                    .text_color(theme.mute)
                    .child(detail),
            )
    }
}

/// One request: when, the tool with its arguments, who asked, and how it went.
fn render_row<Tz: chrono::TimeZone>(
    ix: usize,
    entry: &Entry,
    now: &chrono::DateTime<Tz>,
    theme: &FilamentTheme,
) -> AnyElement
where
    Tz::Offset: std::fmt::Display,
{
    let app: String = AppKind::from_id(&entry.app)
        .map_or_else(|| entry.app.clone(), |app| app.title().to_string());
    let who = match (entry.client.is_empty(), entry.client_version.is_empty()) {
        (true, _) => app.to_string(),
        (false, true) => format!("{app} · {}", entry.client),
        (false, false) => format!("{app} · {} {}", entry.client, entry.client_version),
    };
    let outcome = if entry.ok {
        let size = activity::size_label(entry.chars);
        let text = match entry.count {
            Some(1) => format!("1 result · {size}"),
            Some(n) => format!("{n} results · {size}"),
            None => size,
        };
        (text, theme.mute)
    } else if entry.error.is_empty() {
        ("Error".to_string(), theme.danger)
    } else {
        (format!("Error: {}", entry.error), theme.danger)
    };
    div()
        .id(("activity-row", ix))
        .h(theme.sp(ROW_HEIGHT))
        .w_full()
        .px(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(14.0))
        .border_b_1()
        .border_color(theme.line)
        .child(
            div()
                .w(theme.sp(92.0))
                .flex_shrink_0()
                .text_size(theme.sz(12.0))
                .text_color(theme.mute)
                .whitespace_nowrap()
                .child(activity::when(entry.t, now)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(10.0))
                        .min_w_0()
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(FONT_MONO)
                                .text_size(theme.sz(12.5))
                                .text_color(theme.ink)
                                .child(entry.tool.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .font_family(FONT_MONO)
                                .text_size(theme.sz(11.5))
                                .text_color(theme.mute)
                                .truncate()
                                .child(entry.args.clone()),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(theme.sz(11.5))
                        .text_color(theme.mute)
                        .truncate()
                        .child(who),
                ),
        )
        .child(
            div()
                .w(theme.sp(190.0))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(3.0))
                .child(
                    div()
                        .max_w_full()
                        .text_size(theme.sz(12.0))
                        .text_color(outcome.1)
                        .truncate()
                        .child(SharedString::from(outcome.0)),
                )
                .child(
                    div()
                        .text_size(theme.sz(11.5))
                        .text_color(theme.mute)
                        .child(duration_label(entry.ms)),
                ),
        )
        .into_any_element()
}

/// "34 ms" or "1.2 s".
fn duration_label(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_filters_read_plainly() {
        assert_eq!(duration_label(34), "34 ms");
        assert_eq!(duration_label(1234), "1.2 s");
        let entry = Entry {
            app: "mail".into(),
            tool: "x".into(),
            ..Entry::default()
        };
        assert!(Filter::All.matches(&entry));
        assert!(Filter::App(AppKind::Mail).matches(&entry));
        assert!(!Filter::App(AppKind::Edit).matches(&entry));
    }
}
