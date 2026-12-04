//! Find in files (Ctrl+Alt+F, or "Find in files…" in the palette): searches
//! every Markdown file in the sidebar's folders, and every open document, in
//! a panel that takes the sidebar's place.
//!
//! The search runs on the background executor (`md_core::find_in_files`)
//! 150 ms after the query or an option last changed; a newer search cancels
//! the one running. Open documents are searched as they are in the editor,
//! saved or not. Files over a few megabytes, and ones that aren't UTF-8 text,
//! are skipped, and at most 2,000 matches are listed. Results are grouped by
//! file; choosing one opens the file with the match selected.
//!
//! While the panel shows results they are kept current: a change on disk
//! under the sidebar's folders, or an edit to an open document, searches
//! again after 400 ms of quiet (`find_refresh.rs`). The list stays until the
//! new results land, and the selected result is found again in them.

use super::file_ops::PanelInput;
use super::find_refresh::{HitKey, REFRESH_DEBOUNCE, Runs, relocate, wants_refresh};
use super::{ActiveInput, EditApp, display_name};
use filament_ui::{
    ButtonVariant, FONT_MONO, FieldState, FilamentTheme, FlControl, FlField, Icon, InputKeyOutcome,
    TextBuffer, canonical_key, fl_error_mark, fl_icon, fl_icon_button, fl_scrollbar, fl_tooltip,
};
use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, FontWeight, HighlightStyle, Keystroke,
    ScrollStrategy, SharedString, StyledText, Task, UniformListScrollHandle, Window, div,
    prelude::*, px, relative, uniform_list,
};
use md_core::find_in_files::{FileHits, SearchLimits, SearchResults, SearchSource, search_files};
use md_core::{FindOptions, Finder};
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long typing must pause before a search starts.
const DEBOUNCE: Duration = Duration::from_millis(150);
const ROW_HEIGHT: f32 = 26.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// The heading of a file's matches.
    File(usize),
    /// A match: file, then match.
    Hit(usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Toggle {
    Case,
    WholeWord,
    Regex,
}

#[derive(Default)]
pub(super) struct FileSearch {
    pub(super) open: bool,
    pub(super) input: TextBuffer,
    options: FindOptions,
    results: Option<Arc<SearchResults>>,
    /// The listed rows: each file's heading, and its matches unless it is
    /// collapsed.
    rows: Vec<Row>,
    collapsed: HashSet<PathBuf>,
    /// The row Enter opens.
    highlighted: Option<usize>,
    /// The row opened last, so Enter moves on to the next.
    opened: Option<usize>,
    /// Why the query can't be searched for.
    error: Option<String>,
    searching: bool,
    runs: Runs,
    cancel: Arc<AtomicBool>,
    pending: Option<Task<()>>,
    scroll: UniformListScrollHandle,
}

impl FileSearch {
    fn rebuild_rows(&mut self) {
        self.rows.clear();
        if let Some(results) = &self.results {
            for (fi, file) in results.files.iter().enumerate() {
                self.rows.push(Row::File(fi));
                if !self.collapsed.contains(&file.path) {
                    self.rows
                        .extend((0..file.hits.len()).map(|hi| Row::Hit(fi, hi)));
                }
            }
        }
        if self.highlighted.is_some_and(|r| r >= self.rows.len()) {
            self.highlighted = None;
        }
        self.opened = None;
    }

    /// The next match row after `from` (`forward`) or before it.
    fn step_hit(&self, from: Option<usize>, forward: bool) -> Option<usize> {
        let is_hit = |i: &usize| matches!(self.rows[*i], Row::Hit(..));
        match (from, forward) {
            (None, true) => (0..self.rows.len()).find(is_hit),
            (None, false) => (0..self.rows.len()).rev().find(is_hit),
            (Some(at), true) => (at + 1..self.rows.len()).find(is_hit),
            (Some(at), false) => (0..at).rev().find(is_hit),
        }
    }

    fn hit_at(&self, row: usize) -> Option<(&FileHits, usize)> {
        let Row::Hit(fi, hi) = *self.rows.get(row)? else {
            return None;
        };
        Some((self.results.as_ref()?.files.get(fi)?, hi))
    }

    /// The highlighted result, and whether Enter has opened it already.
    fn selected_hit(&self) -> Option<(HitKey, bool)> {
        let row = self.highlighted?;
        let (file, hi) = self.hit_at(row)?;
        Some((HitKey::new(file, &file.hits[hi]), self.opened == Some(row)))
    }

    /// Highlights the result `selected` was, where the new results have it.
    /// A file that vanished or lost its matches takes its result with it.
    fn restore_selection(&mut self, selected: Option<(HitKey, bool)>) {
        let Some((key, was_opened)) = selected else {
            return;
        };
        let Some(results) = &self.results else {
            return;
        };
        let Some((fi, hi)) = relocate(&key, &results.files) else {
            return;
        };
        self.highlighted = self.rows.iter().position(|r| *r == Row::Hit(fi, hi));
        if was_opened {
            self.opened = self.highlighted;
        }
    }

    /// What the line under the field says.
    fn status(&self) -> Option<String> {
        if let Some(err) = &self.error {
            return Some(err.clone());
        }
        if self.input.is_empty() {
            return None;
        }
        let Some(results) = &self.results else {
            return Some("Searching…".to_string());
        };
        let mut parts = Vec::new();
        if results.total == 0 {
            parts.push(format!(
                "No results in {} {}",
                results.searched,
                plural(results.searched, "file", "files")
            ));
        } else {
            parts.push(format!(
                "{} {} in {} {}",
                thousands(results.total),
                plural(results.total, "result", "results"),
                results.files.len(),
                plural(results.files.len(), "file", "files")
            ));
        }
        if results.capped {
            parts.push(format!("first {} shown", thousands(results.total)));
        }
        let skipped = results.skipped_large + results.skipped_unreadable;
        if skipped > 0 {
            parts.push(format!(
                "{skipped} {} skipped (too large, or not text)",
                plural(skipped, "file", "files")
            ));
        }
        Some(parts.join(" · "))
    }
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

/// `n` with a comma between thousands: 2,000.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What to search: the scanned files in the sidebar's folders, in tree
/// order, then the open documents outside them. `texts` holds the open
/// documents' text as edited, which is searched in place of the file.
fn search_sources(
    files: impl IntoIterator<Item = PathBuf>,
    mut texts: Vec<(PathBuf, String)>,
) -> Vec<SearchSource> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for path in files {
        if !seen.insert(path.clone()) {
            continue;
        }
        let text = texts
            .iter()
            .position(|(p, _)| *p == path)
            .map(|i| texts.remove(i).1);
        out.push(SearchSource { path, text });
    }
    for (path, text) in texts {
        if seen.insert(path.clone()) {
            out.push(SearchSource {
                path,
                text: Some(text),
            });
        }
    }
    out
}

impl EditApp {
    pub(super) fn open_file_search(&mut self, cx: &mut Context<Self>) {
        let search = &mut self.file_search;
        let was_open = search.open;
        search.open = true;
        if let Some(sel) = self.doc.editor.buffer.selected_text()
            && !sel.contains('\n')
            && !sel.trim().is_empty()
            && sel.len() <= 80
        {
            let query = if search.options.regex {
                md_core::escape_regex(sel)
            } else {
                sel.to_owned()
            };
            search.input.set_text(query);
        }
        search.input.select_all();
        self.palette_open = false;
        self.quick_open = None;
        self.file_ops.edit = None;
        self.sidebar_open = true;
        if self.focus_mode {
            self.focus_mode = false;
        }
        self.persist_config();
        self.active_input = ActiveInput::Panel(PanelInput::Search);
        // Opening it again searches again: files may have changed.
        if !was_open || self.file_search.results.is_none() {
            self.start_file_search(Duration::ZERO, cx);
        } else {
            self.start_file_search(DEBOUNCE, cx);
        }
        cx.notify();
    }

    pub(super) fn close_file_search(&mut self, cx: &mut Context<Self>) {
        let search = &mut self.file_search;
        search.open = false;
        search.cancel.store(true, Ordering::Relaxed);
        search.runs.cancel();
        search.pending = None;
        search.searching = false;
        if self.active_input == ActiveInput::Panel(PanelInput::Search) {
            self.active_input = ActiveInput::Editor;
        }
        cx.notify();
    }

    pub(super) fn file_search_query_changed(&mut self, cx: &mut Context<Self>) {
        self.start_file_search(DEBOUNCE, cx);
    }

    fn toggle_file_search_option(&mut self, toggle: Toggle, cx: &mut Context<Self>) {
        let options = &mut self.file_search.options;
        let flag = match toggle {
            Toggle::Case => &mut options.case_sensitive,
            Toggle::WholeWord => &mut options.whole_word,
            Toggle::Regex => &mut options.regex,
        };
        *flag = !*flag;
        self.start_file_search(Duration::ZERO, cx);
        cx.notify();
    }

    /// Starts searching for the query after `delay`, cancelling the search
    /// before it.
    fn start_file_search(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.run_file_search(delay, false, cx);
    }

    /// Searches again because files or open documents changed, once they
    /// stop changing. The results on show stay until the new ones land.
    pub(super) fn refresh_file_search(&mut self, cx: &mut Context<Self>) {
        let search = &self.file_search;
        if wants_refresh(search.open, search.input.is_empty(), search.error.is_some()) {
            self.run_file_search(REFRESH_DEBOUNCE, search.results.is_some(), cx);
        }
    }

    /// Starts the search for the query after `delay`; `refresh` says it only
    /// brings the results on show up to date (see [`Runs::begin`]).
    fn run_file_search(&mut self, delay: Duration, refresh: bool, cx: &mut Context<Self>) {
        let search = &mut self.file_search;
        search.cancel.store(true, Ordering::Relaxed);
        search.cancel = Arc::new(AtomicBool::new(false));
        search.pending = None;
        search.error = None;
        let query = search.input.as_str().to_owned();
        let options = search.options;
        if query.is_empty() {
            search.runs.cancel();
            search.searching = false;
            search.results = None;
            search.rebuild_rows();
            cx.notify();
            return;
        }
        // A bad pattern is said at once, without waiting.
        if let Err(err) = Finder::new(&query, options) {
            search.runs.cancel();
            search.searching = false;
            search.error = Some(err.to_string());
            search.results = None;
            search.rebuild_rows();
            cx.notify();
            return;
        }
        let (generation, refresh) = search.runs.begin(refresh);
        // A refresh shows no sign of itself until it is searching: the list
        // stays as it is while changes settle.
        search.searching = !refresh;
        let cancel = search.cancel.clone();
        search.pending = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            // Gathered now, so open documents are searched as they are now.
            let Ok(sources) = this.update(cx, |this, cx| {
                if this.file_search.runs.is_current(generation) {
                    this.file_search.searching = true;
                    cx.notify();
                }
                this.file_search_sources()
            }) else {
                return;
            };
            let task_cancel = cancel.clone();
            let found = cx
                .background_spawn(async move {
                    search_files(
                        &query,
                        options,
                        &sources,
                        SearchLimits::default(),
                        &task_cancel,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.finish_file_search(generation, found, cx)
            });
        }));
    }

    fn file_search_sources(&self) -> Vec<SearchSource> {
        let files: Vec<PathBuf> = self
            .all_roots()
            .flat_map(|r| r.scan.entries.iter())
            .filter(|e| !e.is_dir)
            .map(|e| e.path.clone())
            .collect();
        let texts = self
            .ordered_docs()
            .into_iter()
            .filter_map(|d| Some((d.path.clone()?, d.editor.buffer.as_str().to_owned())))
            .collect();
        search_sources(files, texts)
    }

    fn finish_file_search(
        &mut self,
        generation: u64,
        found: Result<SearchResults, md_core::FindError>,
        cx: &mut Context<Self>,
    ) {
        let search = &mut self.file_search;
        let Some(refresh) = search.runs.finish(generation) else {
            return;
        };
        search.searching = false;
        search.pending = None;
        // Where the selected result was, to find it in the new results.
        let selected = if refresh { search.selected_hit() } else { None };
        match found {
            Ok(results) if results.cancelled => return,
            Ok(results) => {
                search.results = Some(Arc::new(results));
                search.error = None;
            }
            Err(err) => {
                search.results = None;
                search.error = Some(err.to_string());
            }
        }
        search.highlighted = None;
        search.rebuild_rows();
        if refresh {
            search.restore_selection(selected);
        } else {
            search.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn toggle_file_collapsed(&mut self, file: usize, cx: &mut Context<Self>) {
        let search = &mut self.file_search;
        let Some(path) = search
            .results
            .as_ref()
            .and_then(|r| r.files.get(file))
            .map(|f| f.path.clone())
        else {
            return;
        };
        if !search.collapsed.remove(&path) {
            search.collapsed.insert(path);
        }
        search.rebuild_rows();
        cx.notify();
    }

    /// Opens the file of the match at `row` with the match selected. With
    /// `to_editor`, the editor takes the keys; otherwise the panel keeps
    /// them, so Enter and the arrows go on through the matches.
    fn open_file_search_hit(&mut self, row: usize, to_editor: bool, cx: &mut Context<Self>) {
        let Some((file, hi)) = self.file_search.hit_at(row) else {
            return;
        };
        let path = file.path.clone();
        let hit = file.hits[hi].clone();
        let keep_input = self.active_input;
        self.open_path(path.clone(), cx);
        if self.doc.path.as_deref() != Some(path.as_path()) {
            return;
        }
        let editor = &mut self.doc.editor;
        let text = editor.buffer.as_str();
        if text.get(hit.range.clone()) == Some(hit.matched.as_str()) {
            editor.buffer.move_to(hit.range.start, false);
            editor.buffer.move_to(hit.range.end, true);
        } else {
            // The text changed since the search: go to the line.
            editor.jump_to_line(hit.line.saturating_sub(1));
        }
        editor.reveal_cursor();
        let search = &mut self.file_search;
        search.highlighted = Some(row);
        search.opened = Some(row);
        self.active_input = if to_editor {
            ActiveInput::Editor
        } else {
            keep_input
        };
        cx.notify();
    }

    /// Keys while the search field has them. Returns whether the key was
    /// handled.
    pub(super) fn file_search_key(
        &mut self,
        ks: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = &ks.modifiers;
        let ctrl = m.control || m.platform;
        let key = canonical_key(&ks.key);
        if m.alt && !ctrl {
            let toggle = match key.as_str() {
                "c" => Some(Toggle::Case),
                "w" => Some(Toggle::WholeWord),
                "r" => Some(Toggle::Regex),
                _ => None,
            };
            if let Some(toggle) = toggle {
                cx.stop_propagation();
                self.toggle_file_search_option(toggle, cx);
                return true;
            }
        }
        let search = &mut self.file_search;
        match key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.active_input = ActiveInput::Editor;
                cx.notify();
                return true;
            }
            "down" | "up" if !ctrl => {
                cx.stop_propagation();
                let next = search.step_hit(search.highlighted, key == "down");
                if let Some(row) = next.or(search.highlighted) {
                    search.highlighted = Some(row);
                    search.scroll.scroll_to_item(row, ScrollStrategy::Center);
                }
                cx.notify();
                return true;
            }
            "enter" if !ctrl => {
                cx.stop_propagation();
                let forward = !m.shift;
                let row = match search.highlighted {
                    Some(row) if search.opened != Some(row) => Some(row),
                    at => search.step_hit(at, forward).or(at),
                };
                if let Some(row) = row {
                    search.scroll.scroll_to_item(row, ScrollStrategy::Center);
                    self.open_file_search_hit(row, false, cx);
                }
                return true;
            }
            _ => {}
        }
        if let Some(forward) = filament_ui::tab_direction(ks) {
            cx.stop_propagation();
            filament_ui::fl_focus_step(forward, window);
            return true;
        }
        let before = search.input.as_str().to_owned();
        if search.input.handle_keystroke(ks, false, false, cx) == InputKeyOutcome::Ignored {
            return false;
        }
        cx.stop_propagation();
        if search.input.as_str() != before {
            self.file_search_query_changed(cx);
        }
        cx.notify();
        true
    }

    /// The panel, in the sidebar's place.
    pub(super) fn render_search_panel(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let search = &self.file_search;
        let input = ActiveInput::Panel(PanelInput::Search);
        let focused = self.active_input == input;
        let invalid = search.error.is_some();

        let header = div()
            .w_full()
            .pl(px(12.0))
            .pr(px(6.0))
            .pt(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(theme.sz(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.mute)
                    .child("FIND IN FILES"),
            )
            .child(
                fl_icon_button(
                    "file-search-close",
                    Icon::Close,
                    "Close",
                    Some("Ctrl+Alt+F".into()),
                    ButtonVariant::Ghost,
                    None,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.close_file_search(cx))),
            );

        let field = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h(theme.sp(32.0))
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .bg(theme.bg)
            .fl_field_edge(FieldState::focused(focused).error(invalid), theme)
            .cursor(CursorStyle::IBeam)
            .map(|d| self.field_mouse_handlers(d, input, cx))
            .child(fl_icon(Icon::Search, 13.0, theme.mute))
            .child(div().flex_1().min_w_0().child(search.input.render_content(
                "Search all files…",
                focused,
                false,
                false,
                13.0,
                18.0,
                theme,
            )))
            .when(invalid, |d| d.child(fl_error_mark(theme)));

        let options = search.options;
        let toggles = div()
            .flex()
            .flex_row()
            .gap(px(4.0))
            .child(Self::file_search_toggle(
                "fif-case",
                "Aa".into_any_element(),
                ("Match case", "Alt+C"),
                Toggle::Case,
                options.case_sensitive,
                theme,
                cx,
            ))
            .child(Self::file_search_toggle(
                "fif-word",
                div().underline().child("ab").into_any_element(),
                ("Match whole word", "Alt+W"),
                Toggle::WholeWord,
                options.whole_word,
                theme,
                cx,
            ))
            .child(Self::file_search_toggle(
                "fif-regex",
                ".*".into_any_element(),
                ("Use regular expression", "Alt+R"),
                Toggle::Regex,
                options.regex,
                theme,
                cx,
            ));

        let status = search.status();
        let status_line = div()
            .w_full()
            .px(px(12.0))
            .pb(px(6.0))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(6.0))
            .text_size(theme.sz(11.5))
            .text_color(if invalid { theme.danger } else { theme.mute })
            .when_some(status, |d, status| d.child(div().min_w_0().child(status)))
            .when(search.searching && search.results.is_some(), |d| {
                d.child(div().flex_shrink_0().text_color(theme.mute).child("…"))
            });

        let count = search.rows.len();
        let list: AnyElement = if count == 0 {
            div()
                .px(px(12.0))
                .py(px(6.0))
                .text_size(theme.sz(12.0))
                .text_color(theme.mute)
                .child(if search.input.is_empty() {
                    "Type to search the Markdown files in the sidebar's folders and every open document."
                } else {
                    ""
                })
                .into_any_element()
        } else {
            let row_theme = *theme;
            let mut list = uniform_list(
                "file-search-results",
                count,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    range
                        .filter_map(|ix| this.render_file_search_row(ix, &row_theme, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(search.scroll.clone())
            .flex_1()
            .min_h_0()
            .w_full();
            list.style().scrollbar_width = Some(px(filament_ui::SCROLLBAR_SIZE).into());
            let handle = search.scroll.0.borrow().base_handle.clone();
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(list)
                .child(fl_scrollbar("file-search-sb", &handle, theme))
                .into_any_element()
        };

        div()
            .w(theme.sp(300.0))
            .max_w(relative(0.5))
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .flex_shrink_0()
            .bg(theme.surf)
            .border_r_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .pt(px(6.0))
                    .pb(px(8.0))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().flex_1().min_w(px(140.0)).flex().child(field))
                    .child(toggles),
            )
            .child(status_line)
            .child(div().w_full().h(px(1.0)).flex_shrink_0().bg(theme.line))
            .child(list)
            .into_any_element()
    }

    fn file_search_toggle(
        id: &'static str,
        label: AnyElement,
        (tip, kbd): (&'static str, &'static str),
        toggle: Toggle,
        on: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .w(theme.sp(30.0))
            .h(theme.sp(30.0))
            .border_1()
            .border_color(if on { theme.sig } else { theme.line2 })
            .bg(if on { theme.selected } else { theme.surf })
            .text_size(theme.sz(12.0))
            .font_family(FONT_MONO)
            .text_color(if on { theme.ink } else { theme.mute })
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover))
            .fl_focusable(theme)
            .tooltip(fl_tooltip(tip, Some(kbd.into()), theme))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_file_search_option(toggle, cx)))
            .child(label)
            .into_any_element()
    }

    fn render_file_search_row(
        &self,
        ix: usize,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let search = &self.file_search;
        let results = search.results.as_ref()?;
        let highlighted = search.highlighted == Some(ix);
        let row = div()
            .id(("fif-row", ix))
            .w_full()
            .h(theme.sp(ROW_HEIGHT))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .when(highlighted, |d| {
                d.bg(theme.selected).border_l_2().border_color(theme.sig)
            })
            .hover(|s| {
                s.bg(if highlighted {
                    theme.selected
                } else {
                    theme.hover
                })
            });
        Some(match *search.rows.get(ix)? {
            Row::File(fi) => {
                let file = results.files.get(fi)?;
                let collapsed = search.collapsed.contains(&file.path);
                let edited = self
                    .find_doc_by_path(&file.path)
                    .and_then(|id| self.doc_ref(id))
                    .is_some_and(|d| d.is_dirty());
                let folder = file
                    .path
                    .parent()
                    .map(|p| self.folder_label(p))
                    .unwrap_or_default();
                row.pl(px(6.0))
                    .pr(px(10.0))
                    .fl_focusable_inset(theme)
                    .tooltip(fl_tooltip(file.path.display().to_string(), None, theme))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_file_collapsed(fi, cx)))
                    .child(
                        div()
                            .w(px(14.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .child(fl_icon(
                                if collapsed {
                                    Icon::ChevronRight
                                } else {
                                    Icon::ChevronDown
                                },
                                10.0,
                                theme.mute,
                            )),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(relative(0.7))
                            .text_size(theme.sz(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink)
                            .truncate()
                            .child(display_name(&file.path)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.sz(11.0))
                            .text_color(theme.mute)
                            .truncate()
                            .child(folder),
                    )
                    .when(edited, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(theme.sz(11.0))
                                .text_color(theme.warn)
                                .child("unsaved"),
                        )
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(10.5))
                            .text_color(theme.mute)
                            .child(file.hits.len().to_string()),
                    )
                    .into_any_element()
            }
            Row::Hit(fi, hi) => {
                let hit = results.files.get(fi)?.hits.get(hi)?;
                let snippet = StyledText::new(SharedString::from(hit.snippet.text.clone()))
                    .with_highlights([(
                        hit.snippet.hit.clone(),
                        HighlightStyle {
                            color: Some(theme.ink),
                            background_color: Some(theme.warn.opacity(0.3)),
                            font_weight: Some(FontWeight::SEMIBOLD),
                            ..Default::default()
                        },
                    )]);
                row.pl(px(14.0))
                    .pr(px(10.0))
                    .fl_focusable_inset(theme)
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        // A click moves on to the editor; Enter on a row
                        // tabbed to stays in the list.
                        let to_editor = event.mouse_position().is_some();
                        this.open_file_search_hit(ix, to_editor, cx);
                    }))
                    .child(
                        div()
                            .w(theme.sp(34.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .font_family(FONT_MONO)
                            .text_size(theme.sz(10.5))
                            .text_color(theme.mute)
                            .child(hit.line.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.sz(12.0))
                            .text_color(theme.mute)
                            .truncate()
                            .child(snippet),
                    )
                    .into_any_element()
            }
        })
    }

    /// A file's folder as the results show it: inside a sidebar folder, its
    /// path from there; elsewhere, with `~` for home.
    fn folder_label(&self, dir: &Path) -> String {
        for root in self.all_roots() {
            if let Ok(rel) = dir.strip_prefix(&root.path) {
                let name = root.name();
                return if rel.as_os_str().is_empty() {
                    name
                } else {
                    format!("{name}/{}", rel.display())
                };
            }
        }
        let home = std::env::var_os("HOME").map(PathBuf::from);
        match home.as_deref().and_then(|h| dir.strip_prefix(h).ok()) {
            Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Some(rest) => format!("~/{}", rest.display()),
            None => dir.display().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_documents_replace_their_files_and_others_follow() {
        let files = vec![
            PathBuf::from("/n/a.md"),
            PathBuf::from("/n/b.md"),
            PathBuf::from("/n/a.md"),
        ];
        let texts = vec![
            (PathBuf::from("/x/outside.md"), "o".to_string()),
            (PathBuf::from("/n/b.md"), "edited".to_string()),
        ];
        let sources = search_sources(files, texts);
        let listed: Vec<(&str, Option<&str>)> = sources
            .iter()
            .map(|s| (s.path.to_str().unwrap(), s.text.as_deref()))
            .collect();
        assert_eq!(
            listed,
            [
                ("/n/a.md", None),
                ("/n/b.md", Some("edited")),
                ("/x/outside.md", Some("o")),
            ]
        );
    }

    #[test]
    fn counts_read_plainly() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(2000), "2,000");
        assert_eq!(thousands(1234567), "1,234,567");
    }

    fn results(hits_per_file: &[usize]) -> SearchResults {
        let hit = md_core::find_in_files::Hit {
            line: 1,
            range: 0..1,
            matched: "a".into(),
            snippet: md_core::find_in_files::Snippet {
                text: "a".into(),
                hit: 0..1,
            },
        };
        SearchResults {
            files: hits_per_file
                .iter()
                .enumerate()
                .map(|(i, &n)| FileHits {
                    path: PathBuf::from(format!("/n/{i}.md")),
                    hits: vec![hit.clone(); n],
                    from_editor: false,
                })
                .collect(),
            total: hits_per_file.iter().sum(),
            ..Default::default()
        }
    }

    #[test]
    fn rows_list_each_file_then_its_matches_unless_collapsed() {
        let mut search = FileSearch {
            results: Some(Arc::new(results(&[2, 1]))),
            ..Default::default()
        };
        search.rebuild_rows();
        assert_eq!(
            search.rows,
            [
                Row::File(0),
                Row::Hit(0, 0),
                Row::Hit(0, 1),
                Row::File(1),
                Row::Hit(1, 0)
            ]
        );
        assert_eq!(search.step_hit(None, true), Some(1));
        assert_eq!(search.step_hit(Some(2), true), Some(4));
        assert_eq!(search.step_hit(Some(4), true), None);
        assert_eq!(search.step_hit(Some(4), false), Some(2));
        assert_eq!(search.step_hit(None, false), Some(4));

        search.collapsed.insert(PathBuf::from("/n/0.md"));
        search.rebuild_rows();
        assert_eq!(search.rows, [Row::File(0), Row::File(1), Row::Hit(1, 0)]);
    }

    #[test]
    fn the_status_says_how_many_and_what_was_left_out() {
        let mut search = FileSearch::default();
        assert_eq!(search.status(), None);
        search.input.set_text("a");
        assert_eq!(search.status().as_deref(), Some("Searching…"));
        let mut found = results(&[2, 1]);
        found.capped = true;
        found.skipped_large = 1;
        search.results = Some(Arc::new(found));
        assert_eq!(
            search.status().as_deref(),
            Some("3 results in 2 files · first 3 shown · 1 file skipped (too large, or not text)")
        );
        search.results = Some(Arc::new(SearchResults {
            searched: 4,
            ..Default::default()
        }));
        assert_eq!(search.status().as_deref(), Some("No results in 4 files"));
        search.error = Some("Unclosed group".into());
        assert_eq!(search.status().as_deref(), Some("Unclosed group"));
    }
}
