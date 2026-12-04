//! Go to file (Ctrl+Alt+O, or "Go to file…" in the palette): type part of a
//! file's name or path and press Enter to open it.
//!
//! It lists the Markdown files the sidebar's folders hold (from their last
//! scan, so opening it reads nothing from disk), the open documents and the
//! recent files. Each is matched as its path inside its folder, fuzzily
//! (`md_core::fuzzy`): typed letters in order, best first. With nothing
//! typed, the recent files come first. The candidates are prepared once
//! when it opens (and again when a folder's scan changes), so each
//! keystroke only ranks them.

use super::file_ops::{PanelInput, key_hints};
use super::{ActiveInput, EditApp, display_name};
use filament_ui::{
    FieldState, FilamentTheme, FlField, Icon, InputKeyOutcome, TextBuffer, canonical_key, fl_icon,
    fl_panel,
};
use gpui::{
    AnyElement, Context, CursorStyle, FontWeight, HighlightStyle, Keystroke, MouseButton,
    ScrollStrategy, SharedString, StyledText, UniformListScrollHandle, div, prelude::*, px,
    uniform_list,
};
use md_core::fuzzy::{FuzzyQuery, FuzzyTarget, Ranked, fuzzy_positions, fuzzy_rank};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// The most results listed.
const MAX_RESULTS: usize = 200;
/// Rows shown before the list scrolls.
const VISIBLE_ROWS: usize = 10;
const ROW_HEIGHT: f32 = 34.0;

/// A file Go to file can open.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    path: PathBuf,
    /// What is matched: the path inside its sidebar folder
    /// ("posts/2024/hello.md", led by the folder's name when there are
    /// several), or for a file outside them its folder's name and its own.
    text: String,
    /// Where the file name starts in `text`, in bytes.
    name_at: usize,
    /// The folder shown after the name, in place of `text`'s folders: for a
    /// file outside the sidebar's folders, where it is ("~/Documents").
    place: Option<String>,
}

impl Candidate {
    fn new(path: PathBuf, text: String, place: Option<String>) -> Self {
        let name_at = text.rfind('/').map_or(0, |i| i + 1);
        Self {
            path,
            text,
            name_at,
            place,
        }
    }
}

pub(super) struct QuickOpen {
    pub(super) input: TextBuffer,
    candidates: Vec<Candidate>,
    targets: Vec<FuzzyTarget>,
    results: Vec<Ranked>,
    selected: usize,
    scroll: UniformListScrollHandle,
}

impl QuickOpen {
    fn new(candidates: Vec<Candidate>, recent: &HashMap<PathBuf, usize>) -> Self {
        let mut qo = Self {
            input: TextBuffer::new(),
            candidates: Vec::new(),
            targets: Vec::new(),
            results: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
        };
        qo.set_candidates(candidates, recent);
        qo
    }

    fn set_candidates(&mut self, candidates: Vec<Candidate>, recent: &HashMap<PathBuf, usize>) {
        self.targets = candidates
            .iter()
            .map(|c| {
                let target = FuzzyTarget::new(&c.text);
                match recent.get(&c.path) {
                    Some(&rank) => target.with_recent(rank),
                    None => target,
                }
            })
            .collect();
        let keep = self.selected_candidate().map(|c| c.path.clone());
        self.candidates = candidates;
        self.rank(keep);
    }

    /// Ranks the candidates for what is typed, keeping `keep` selected if it
    /// is listed, or else the best.
    fn rank(&mut self, keep: Option<PathBuf>) {
        let query = FuzzyQuery::new(self.input.as_str());
        self.results = fuzzy_rank(&query, &self.targets, MAX_RESULTS);
        self.selected = keep
            .and_then(|path| {
                self.results
                    .iter()
                    .position(|r| self.candidates[r.index].path == path)
            })
            .unwrap_or(0);
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Center);
    }

    fn selected_candidate(&self) -> Option<&Candidate> {
        let r = self.results.get(self.selected)?;
        self.candidates.get(r.index)
    }

    fn step(&mut self, delta: isize) {
        let len = self.results.len();
        if len == 0 {
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, len as isize - 1) as usize;
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Center);
    }
}

/// `path` with the home folder written as `~`.
fn tilde(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
        && !home.as_os_str().is_empty()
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

/// The candidates for Go to file: the files under `roots` (each with its
/// name and scanned files), then `others` (open and recent files) not
/// among them.
fn build_candidates<'a>(
    roots: &[(String, &'a Path, Vec<&'a Path>)],
    others: impl IntoIterator<Item = &'a Path>,
) -> Vec<Candidate> {
    let mut seen: HashSet<&Path> = HashSet::new();
    let mut out = Vec::new();
    let several = roots.len() > 1;
    for (name, root, files) in roots {
        for &file in files {
            let Ok(rel) = file.strip_prefix(root) else {
                continue;
            };
            if !seen.insert(file) {
                continue;
            }
            let rel = rel.to_string_lossy();
            let text = if several {
                format!("{name}/{rel}")
            } else {
                rel.into_owned()
            };
            out.push(Candidate::new(file.to_path_buf(), text, None));
        }
    }
    for path in others {
        if !seen.insert(path) {
            continue;
        }
        let name = display_name(path);
        let parent = path.parent();
        let text = match parent.and_then(Path::file_name) {
            Some(folder) => format!("{}/{name}", folder.to_string_lossy()),
            None => name,
        };
        out.push(Candidate::new(path.to_path_buf(), text, parent.map(tilde)));
    }
    out
}

/// Byte ranges in `text` of the characters at `positions` (character
/// indices, ascending), joined where they touch.
fn char_ranges(text: &str, positions: &[usize]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut want = positions.iter().peekable();
    for (ci, (bi, ch)) in text.char_indices().enumerate() {
        let Some(&&next) = want.peek() else {
            break;
        };
        if next != ci {
            continue;
        }
        want.next();
        let end = bi + ch.len_utf8();
        match out.last_mut() {
            Some(last) if last.end == bi => last.end = end,
            _ => out.push(bi..end),
        }
    }
    out
}

/// `ranges` (sorted) clipped to `within`, counted from its start.
fn clip_ranges(ranges: &[Range<usize>], within: Range<usize>) -> Vec<Range<usize>> {
    ranges
        .iter()
        .filter_map(|r| {
            let start = r.start.max(within.start);
            let end = r.end.min(within.end);
            (start < end).then(|| start - within.start..end - within.start)
        })
        .collect()
}

impl EditApp {
    /// The files Go to file lists, and how recently each was opened.
    fn quick_open_candidates(&self) -> (Vec<Candidate>, HashMap<PathBuf, usize>) {
        let roots: Vec<(String, &Path, Vec<&Path>)> = self
            .all_roots()
            .map(|r| {
                let files = r
                    .scan
                    .entries
                    .iter()
                    .filter(|e| !e.is_dir)
                    .map(|e| e.path.as_path())
                    .collect();
                (r.name(), r.path.as_path(), files)
            })
            .collect();
        let docs = self.ordered_docs();
        let others = docs
            .iter()
            .filter_map(|d| d.path.as_deref())
            .chain(self.config.recent_files.iter().map(PathBuf::as_path));
        let candidates = build_candidates(&roots, others);
        // The document in the editor is where you are, not where to go.
        let current = self.doc.path.as_deref();
        let recent = self
            .config
            .recent_files
            .iter()
            .filter(|p| Some(p.as_path()) != current)
            .enumerate()
            .map(|(rank, p)| (p.clone(), rank))
            .collect();
        (candidates, recent)
    }

    pub(super) fn open_quick_open(&mut self, cx: &mut Context<Self>) {
        let (candidates, recent) = self.quick_open_candidates();
        self.palette_open = false;
        self.context_menu = None;
        self.file_ops.edit = None;
        self.quick_open = Some(QuickOpen::new(candidates, &recent));
        self.active_input = ActiveInput::Panel(PanelInput::QuickOpen);
        cx.notify();
    }

    pub(super) fn close_quick_open(&mut self, cx: &mut Context<Self>) {
        self.quick_open = None;
        if self.active_input == ActiveInput::Panel(PanelInput::QuickOpen) {
            self.active_input = ActiveInput::Editor;
        }
        cx.notify();
    }

    pub(super) fn quick_open_query_changed(&mut self) {
        if let Some(qo) = self.quick_open.as_mut() {
            qo.rank(None);
        }
    }

    /// A folder's scan changed: Go to file, if open, lists what it holds now.
    pub(super) fn quick_open_scans_changed(&mut self) {
        if self.quick_open.is_none() {
            return;
        }
        let (candidates, recent) = self.quick_open_candidates();
        if let Some(qo) = self.quick_open.as_mut() {
            qo.set_candidates(candidates, &recent);
        }
    }

    fn open_quick_open_choice(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(path) = self.quick_open.as_ref().and_then(|qo| {
            let r = qo.results.get(index)?;
            Some(qo.candidates.get(r.index)?.path.clone())
        }) else {
            return;
        };
        self.close_quick_open(cx);
        self.open_path(path, cx);
    }

    /// Keys while Go to file is open. Returns whether the key was handled.
    pub(super) fn quick_open_key(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let key = canonical_key(&ks.key);
        let Some(qo) = self.quick_open.as_mut() else {
            return false;
        };
        let page = VISIBLE_ROWS as isize - 1;
        let delta = match key.as_str() {
            "up" => Some(-1),
            "down" => Some(1),
            "tab" => Some(if ks.modifiers.shift { -1 } else { 1 }),
            "pageup" if !ctrl => Some(-page),
            "pagedown" if !ctrl => Some(page),
            _ => None,
        };
        if let Some(delta) = delta {
            cx.stop_propagation();
            qo.step(delta);
            cx.notify();
            return true;
        }
        match key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.close_quick_open(cx);
                return true;
            }
            // Edit has no tabs, so Ctrl+Enter opens it the same way.
            "enter" => {
                cx.stop_propagation();
                let selected = qo.selected;
                self.open_quick_open_choice(selected, cx);
                return true;
            }
            // The palette replaces it.
            "k" if ctrl => {
                self.close_quick_open(cx);
                return false;
            }
            _ => {}
        }
        if self.active_input != ActiveInput::Panel(PanelInput::QuickOpen) {
            self.active_input = ActiveInput::Panel(PanelInput::QuickOpen);
        }
        let before = qo.input.as_str().to_owned();
        if qo.input.handle_keystroke(ks, false, false, cx) == InputKeyOutcome::Ignored {
            return false;
        }
        cx.stop_propagation();
        if qo.input.as_str() != before {
            qo.rank(None);
        }
        cx.notify();
        true
    }

    pub(super) fn render_quick_open(
        &self,
        qo: &QuickOpen,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let input = ActiveInput::Panel(PanelInput::QuickOpen);
        let focused = self.active_input == input;
        let field = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h(theme.sp(32.0))
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .bg(theme.bg)
            .fl_field_edge(FieldState::focused(focused), theme)
            .cursor(CursorStyle::IBeam)
            .map(|d| self.field_mouse_handlers(d, input, cx))
            .child(fl_icon(Icon::Search, 14.0, theme.sig))
            .child(div().flex_1().min_w_0().child(qo.input.render_content(
                "Go to file…",
                focused,
                false,
                false,
                14.0,
                20.0,
                theme,
            )));

        let row_h = theme.sp(ROW_HEIGHT);
        let count = qo.results.len();
        let list: AnyElement = if count == 0 {
            div()
                .px(px(14.0))
                .py(px(12.0))
                .text_size(theme.sz(13.0))
                .text_color(theme.mute)
                .child(if qo.candidates.is_empty() {
                    "No Markdown files in the sidebar's folders or recent files"
                } else {
                    "No file name matches"
                })
                .into_any_element()
        } else {
            let row_theme = *theme;
            uniform_list(
                "quick-open-list",
                count,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    let Some(qo) = this.quick_open.as_ref() else {
                        return Vec::new();
                    };
                    let query = FuzzyQuery::new(qo.input.as_str());
                    range
                        .filter_map(|ix| {
                            let r = qo.results.get(ix)?;
                            let candidate = qo.candidates.get(r.index)?;
                            let positions =
                                fuzzy_positions(&query, &qo.targets[r.index]).unwrap_or_default();
                            Some(this.render_quick_open_row(
                                ix,
                                candidate,
                                &positions,
                                ix == qo.selected,
                                &row_theme,
                                cx,
                            ))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(qo.scroll.clone())
            .w_full()
            .h(row_h * count.min(VISIBLE_ROWS) as f32)
            .into_any_element()
        };

        let footer = div()
            .w_full()
            .px(px(14.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(theme.sz(11.0))
                    .text_color(theme.mute)
                    .child(if count >= MAX_RESULTS {
                        format!("Best {MAX_RESULTS} of {}", qo.candidates.len())
                    } else {
                        format!("{count} of {}", qo.candidates.len())
                    }),
            )
            .child(key_hints(
                &[("↑↓", "choose"), ("Enter", "open"), ("Esc", "close")],
                theme,
            ));

        let card = fl_panel(theme, true, true)
            .w(px(560.0))
            .max_w_full()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.line)
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(field),
            )
            .child(list)
            .child(footer);

        div()
            .id("quick-open-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.scrim)
            .flex()
            .flex_col()
            .items_center()
            .pt(px(72.0))
            .px(px(16.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_quick_open(cx)),
            )
            .child(card)
            .into_any_element()
    }

    fn render_quick_open_row(
        &self,
        ix: usize,
        candidate: &Candidate,
        positions: &[usize],
        selected: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hits = char_ranges(&candidate.text, positions);
        let mark = HighlightStyle {
            color: Some(theme.sig),
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let text = &candidate.text;
        let name_range = candidate.name_at..text.len();
        let name = StyledText::new(SharedString::from(text[name_range.clone()].to_string()))
            .with_highlights(
                clip_ranges(&hits, name_range)
                    .into_iter()
                    .map(|r| (r, mark))
                    .collect::<Vec<_>>(),
            );
        let folder: AnyElement = match &candidate.place {
            Some(place) => place.clone().into_any_element(),
            None if candidate.name_at > 0 => {
                let folder_range = 0..candidate.name_at - 1;
                StyledText::new(SharedString::from(text[folder_range.clone()].to_string()))
                    .with_highlights(
                        clip_ranges(&hits, folder_range)
                            .into_iter()
                            .map(|r| (r, mark))
                            .collect::<Vec<_>>(),
                    )
                    .into_any_element()
            }
            None => "".into_any_element(),
        };
        let open = self.find_doc_by_path(&candidate.path).is_some();
        div()
            .id(("quick-open-row", ix))
            .w_full()
            .h(theme.sp(ROW_HEIGHT))
            .px(px(14.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .cursor_pointer()
            .when(selected, |d| {
                d.bg(theme.selected).border_l_2().border_color(theme.sig)
            })
            .hover(|s| {
                s.bg(if selected {
                    theme.selected
                } else {
                    theme.hover
                })
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus_handle);
                this.open_quick_open_choice(ix, cx);
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(gpui::relative(0.6))
                    .text_size(theme.sz(13.5))
                    .text_color(theme.ink)
                    .truncate()
                    .child(name),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme.sz(12.0))
                    .text_color(theme.mute)
                    .truncate()
                    .child(folder),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_size(theme.sz(11.0))
                        .text_color(theme.mute)
                        .child("open"),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_matched_by_their_path_in_the_folder() {
        let root = Path::new("/n");
        let files = [Path::new("/n/a.md"), Path::new("/n/posts/b.md")];
        let one = build_candidates(&[("n".into(), root, files.to_vec())], []);
        let texts: Vec<&str> = one.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["a.md", "posts/b.md"]);
        assert_eq!(one[1].name_at, "posts/".len());

        // With several folders, each path starts with its folder's name.
        let other = Path::new("/w");
        let several = build_candidates(
            &[
                ("n".into(), root, files.to_vec()),
                ("w".into(), other, vec![Path::new("/w/c.md")]),
            ],
            [],
        );
        assert_eq!(several[0].text, "n/a.md");
        assert_eq!(several[2].text, "w/c.md");
    }

    #[test]
    fn open_and_recent_files_outside_the_folders_come_once() {
        let root = Path::new("/n");
        let files = vec![Path::new("/n/a.md")];
        let list = build_candidates(
            &[("n".into(), root, files)],
            [
                Path::new("/n/a.md"),
                Path::new("/elsewhere/notes/todo.md"),
                Path::new("/elsewhere/notes/todo.md"),
            ],
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].text, "notes/todo.md");
        assert_eq!(list[1].place.as_deref(), Some("/elsewhere/notes"));
    }

    #[test]
    fn matched_letters_become_byte_ranges() {
        // "é" is two bytes.
        assert_eq!(char_ranges("café/x.md", &[2, 3, 5]), vec![2..5, 6..7]);
        assert_eq!(clip_ranges(&[2..5, 6..7], 6..10), vec![0..1]);
        assert_eq!(clip_ranges(&[2..5, 6..7], 0..4), vec![2..4]);
    }

    #[test]
    fn the_selection_moves_within_the_results() {
        let candidates: Vec<Candidate> = ["a.md", "b.md", "c.md"]
            .iter()
            .map(|n| Candidate::new(PathBuf::from(format!("/n/{n}")), n.to_string(), None))
            .collect();
        let mut qo = QuickOpen::new(candidates, &HashMap::new());
        assert_eq!(qo.results.len(), 3);
        qo.step(-1);
        assert_eq!(qo.selected, 0);
        qo.step(9);
        assert_eq!(qo.selected, 2);
        qo.input.set_text("b");
        qo.rank(None);
        assert_eq!(
            qo.selected_candidate().map(|c| c.text.as_str()),
            Some("b.md")
        );
    }

    #[test]
    fn recent_files_lead_an_empty_query() {
        let candidates: Vec<Candidate> = ["a.md", "b.md", "c.md"]
            .iter()
            .map(|n| Candidate::new(PathBuf::from(format!("/n/{n}")), n.to_string(), None))
            .collect();
        let recent = HashMap::from([(PathBuf::from("/n/c.md"), 0)]);
        let qo = QuickOpen::new(candidates, &recent);
        assert_eq!(
            qo.selected_candidate().map(|c| c.text.as_str()),
            Some("c.md")
        );
    }
}
