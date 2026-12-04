//! Find in message: a search bar over the open conversation. Matches are highlighted
//! and stepped through in conversation order, in plain-text messages and in messages
//! shown as rendered HTML. An HTML message is searched by its render worker, which
//! reports where each match is drawn (`html_view::HtmlSearch`); until its results are
//! in, the count waits for them. A message whose hidden quoted history holds a match
//! shows it while that search lasts, and keeps it shown once Find closes.

use super::*;
use crate::html_view::{HtmlSearch, MarkColors};
use gpui::Task;
use mail_core::search_query::{Part, SearchQuery};
use std::ops::Range;

pub(super) use crate::html_view::find_ranges;

/// How long the count stays blank while HTML messages are searched, before it says so.
const SEARCHING_DELAY: Duration = Duration::from_millis(150);

#[derive(Clone, Debug, PartialEq)]
pub(super) enum FindWhere {
    /// In block `view` of the message's plain-text blocks.
    Plain { view: usize, range: Range<usize> },
    /// Match `index` of a message shown as rendered HTML, in the order its view found
    /// them. `None` while the message has no view: its text is searched, and the
    /// search scrolls to the message.
    Html { index: Option<usize> },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FindMatch {
    pub message_id: String,
    pub at: FindWhere,
}

/// What the HTML views mark.
#[derive(PartialEq)]
enum MarkSource {
    /// Find's text.
    Find(String),
    /// The words of the search the conversation was found by.
    Search(SearchQuery),
}

/// Find's state for messages shown as HTML.
#[derive(Default)]
pub(super) struct HtmlFind {
    /// What the HTML views of the open conversation were given to mark.
    search: Option<(MarkSource, HtmlSearch)>,
    /// When Find's text last changed.
    started: Option<Instant>,
    /// Some HTML message's results are still out.
    pending: bool,
    /// The search waits for results before scrolling to its first match.
    scroll_pending: bool,
    /// The person stepped through the matches since the text changed: results coming
    /// in keep their place.
    stepped: bool,
    /// Messages whose quoted history this text has opened or left closed.
    decided: HashSet<String>,
    /// Wakes the bar to say "Searching…".
    timer: Option<Task<()>>,
}

/// What Find found in one message of the conversation.
enum MessageHits {
    /// In its plain-text blocks: (block, range).
    Plain(Vec<(usize, Range<usize>)>),
    /// Shown as HTML: how many matches its view found, `None` while they are out.
    Html(Option<usize>),
    /// Shown as HTML, without a view yet: how often its text matches.
    Unrendered(usize),
}

/// The matches of the conversation's messages (`hits`, in conversation order) in
/// reading order, and how many of them come before the first message whose results
/// are still out.
fn combine_matches(hits: Vec<(String, MessageHits)>) -> (Vec<FindMatch>, Option<usize>) {
    let mut out = Vec::new();
    let mut pending_at = None;
    for (message_id, hits) in hits {
        let html = |index| FindMatch {
            message_id: message_id.clone(),
            at: FindWhere::Html { index },
        };
        match hits {
            MessageHits::Plain(ranges) => {
                out.extend(ranges.into_iter().map(|(view, range)| FindMatch {
                    message_id: message_id.clone(),
                    at: FindWhere::Plain { view, range },
                }))
            }
            MessageHits::Html(Some(total)) => out.extend((0..total).map(|i| html(Some(i)))),
            MessageHits::Html(None) => {
                pending_at.get_or_insert(out.len());
            }
            MessageHits::Unrendered(total) => out.extend((0..total).map(|_| html(None))),
        }
    }
    (out, pending_at)
}

/// Which match is current once the matches are rebuilt as results come in: the one
/// the person stepped to, wherever it is now, else the first.
fn keep_place(
    previous: Option<&FindMatch>,
    matches: &[FindMatch],
    stepped: bool,
    current: usize,
) -> usize {
    let at = match previous {
        Some(p) if stepped => matches.iter().position(|m| m == p).unwrap_or(current),
        _ => 0,
    };
    at.min(matches.len().saturating_sub(1))
}

/// The count beside Find's field: "3 of 12". `searching` is set while an HTML
/// message's results are out, so the total isn't known yet: the count stays blank,
/// and says so once that has taken a while (`Some(true)`).
fn find_count_label(
    query_empty: bool,
    total: usize,
    current: usize,
    searching: Option<bool>,
) -> String {
    if query_empty {
        String::new()
    } else if let Some(long) = searching {
        if long {
            "Searching…".to_string()
        } else {
            String::new()
        }
    } else if total == 0 {
        "No matches".to_string()
    } else {
        format!("{} of {}", current + 1, total)
    }
}

/// The reader offset that brings `target` into view with some context above it, or
/// `None` when it is already comfortably in view. All in window coordinates.
fn find_scroll_offset(
    offset_y: Pixels,
    viewport: Bounds<Pixels>,
    target: Bounds<Pixels>,
) -> Option<Pixels> {
    let (margin, context) = (px(40.0), px(120.0));
    (target.top() < viewport.top() + margin || target.bottom() > viewport.bottom() - margin)
        .then(|| offset_y + (viewport.top() + context - target.top()))
}

/// The marks' colours: the theme's accent, soft for every match and stronger, with an
/// outline, for the current one. They lie over the email's text, so they stay light.
fn mark_colors(theme: &FilamentTheme) -> MarkColors {
    MarkColors {
        fill: theme.sig.opacity(0.22),
        current: theme.sig.opacity(0.36),
        outline: theme.sig,
    }
}

impl MailApp {
    pub(super) fn open_find(&mut self, cx: &mut Context<Self>) {
        if self.selected_thread_id.is_none() || self.compose_open {
            return;
        }
        self.find_open = true;
        self.active_input = ActiveInput::Find;
        self.recompute_find(cx);
        cx.notify();
    }

    pub(super) fn close_find(&mut self, cx: &mut Context<Self>) {
        if !self.find_open {
            return;
        }
        self.find_open = false;
        self.find_matches.clear();
        self.find_current = 0;
        self.find_html.pending = false;
        self.find_html.scroll_pending = false;
        self.find_html.timer = None;
        self.quotes.keep_found();
        if self.active_input == ActiveInput::Find {
            self.active_input = ActiveInput::None;
        }
        self.apply_find_highlights(cx);
        cx.notify();
    }

    /// Searches the open conversation for the typed text.
    pub(super) fn recompute_find(&mut self, cx: &mut Context<Self>) {
        self.find_current = 0;
        let needle = self.find_query.as_str().to_string();
        let html = &mut self.find_html;
        html.started = Some(Instant::now());
        html.stepped = false;
        html.decided.clear();
        self.open_quotes_for_find(&needle, cx);
        // The HTML views start searching for the new text.
        let keys = self.thread_html_keys();
        let theme = FilamentTheme::from_mode(self.theme_mode);
        self.sync_html_marks(&keys, &theme, cx);
        let (matches, pending_at) = self.collect_find_matches(&needle, cx);
        self.find_matches = matches;
        self.find_html.pending = pending_at.is_some();
        // Scroll now if the first match can't move any more, else once it is known.
        let settled = pending_at.is_none_or(|at| at > 0);
        self.find_html.scroll_pending = !settled;
        self.find_html.timer = self.find_html.pending.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SEARCHING_DELAY).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
        self.apply_find_highlights(cx);
        if settled {
            self.scroll_to_find_match(cx);
        }
    }

    /// The matches of `needle` in the open conversation, in order, and how many of
    /// them come before the first HTML message whose results are still out.
    fn collect_find_matches(
        &self,
        needle: &str,
        cx: &gpui::App,
    ) -> (Vec<FindMatch>, Option<usize>) {
        let Some(thread) = self
            .selected_thread_id
            .as_deref()
            .and_then(|id| self.store.threads.iter().find(|t| t.id == id))
        else {
            return (Vec::new(), None);
        };
        if needle.is_empty() {
            return (Vec::new(), None);
        }
        let search = self.find_html.search.as_ref().map(|(_, s)| s.id);
        let mut hits = Vec::new();
        for msg in &thread.messages {
            if self.collapsed_messages.contains(&msg.id) {
                continue;
            }
            let found = if self.config.prefer_html && msg.raw_html.is_some() {
                match self.html_views.get(&self.html_view_key(msg)) {
                    Some(view) => MessageHits::Html(
                        search
                            .and_then(|id| view.read(cx).find_count(id))
                            .map(|(total, _)| total),
                    ),
                    None => MessageHits::Unrendered(find_ranges(&msg.plain_text(), needle).len()),
                }
            } else if let Some(views) = self.plain_body_views(&msg.id) {
                MessageHits::Plain(
                    views
                        .iter()
                        .enumerate()
                        .flat_map(|(view, v)| {
                            find_ranges(v.read(cx).text(), needle)
                                .into_iter()
                                .map(move |range| (view, range))
                        })
                        .collect(),
                )
            } else {
                continue;
            };
            hits.push((msg.id.clone(), found));
        }
        combine_matches(hits)
    }

    /// An HTML message's search results came in (or moved with a new layout): count
    /// them in, open its quoted history if the text matches there, and go to the
    /// first match once it is known.
    pub(super) fn html_find_results(&mut self, message_id: &str, cx: &mut Context<Self>) {
        if !self.find_open || self.find_query.is_empty() {
            return;
        }
        let Some(search) = self.find_html.search.as_ref().map(|(_, s)| s.id) else {
            return;
        };
        let Some(view) = self.html_view_of(message_id) else {
            return;
        };
        // Results of a view no longer shown (the history was just opened or closed).
        let Some((_, quoted)) = view.read(cx).find_count(search) else {
            return;
        };
        // Once per text, so the two views of a message can't take turns.
        if self.find_html.decided.insert(message_id.to_string())
            && self.quotes.set_found(message_id, quoted > 0)
        {
            // The message's other view takes its place and searches.
            self.refresh_html_views(cx);
        }
        let previous = self.find_matches.get(self.find_current).cloned();
        let needle = self.find_query.as_str().to_string();
        let (matches, pending_at) = self.collect_find_matches(&needle, cx);
        self.find_matches = matches;
        self.find_html.pending = pending_at.is_some();
        if !self.find_html.pending {
            self.find_html.timer = None;
        }
        self.find_current = keep_place(
            previous.as_ref(),
            &self.find_matches,
            self.find_html.stepped,
            self.find_current,
        );
        self.apply_find_highlights(cx);
        if self.find_html.scroll_pending && pending_at.is_none_or(|at| at > self.find_current) {
            self.find_html.scroll_pending = false;
            self.scroll_to_find_match(cx);
        }
        cx.notify();
    }

    pub(super) fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.find_matches.len();
        if n == 0 {
            return;
        }
        self.find_html.stepped = true;
        self.find_html.scroll_pending = false;
        self.find_current = (self.find_current as isize + delta).rem_euclid(n as isize) as usize;
        self.apply_find_highlights(cx);
        self.scroll_to_find_match(cx);
        cx.notify();
    }

    /// The view of message `message_id` of the open conversation, as it is shown now.
    fn html_view_of(&self, message_id: &str) -> Option<Entity<BlitzHtmlView>> {
        let thread = &self.store.threads[self.selected_thread_index()?];
        let msg = thread.messages.iter().find(|m| m.id == message_id)?;
        self.html_views.get(&self.html_view_key(msg)).cloned()
    }

    /// The keys of the HTML views the open conversation shows.
    fn thread_html_keys(&self) -> Vec<HtmlViewKey> {
        let Some(idx) = self
            .selected_thread_index()
            .filter(|_| self.config.prefer_html)
        else {
            return Vec::new();
        };
        self.store.threads[idx]
            .messages
            .iter()
            .filter(|m| m.raw_html.is_some() && !self.collapsed_messages.contains(&m.id))
            .map(|m| self.html_view_key(m))
            .collect()
    }

    /// What the HTML views mark: Find's text while Find is open, else the words of the
    /// search the conversation was found by. Made again only when that changes.
    fn html_search(&mut self) -> Option<HtmlSearch> {
        let unchanged = match &self.find_html.search {
            Some((MarkSource::Find(text), _)) => self.find_open && text == self.find_query.as_str(),
            Some((MarkSource::Search(q), _)) => {
                !self.find_open && self.active_search().is_some_and(|a| a == q)
            }
            None => {
                if self.find_open {
                    self.find_query.is_empty()
                } else {
                    self.active_search()
                        .is_none_or(|q| !q.highlights_anything())
                }
            }
        };
        if !unchanged {
            self.find_html.search = if self.find_open {
                let text = self.find_query.as_str().to_string();
                (!text.is_empty()).then(|| {
                    let search = HtmlSearch::text(&text);
                    (MarkSource::Find(text), search)
                })
            } else {
                self.active_search()
                    .filter(|q| q.highlights_anything())
                    .cloned()
                    .map(|q| {
                        let terms = q.clone();
                        let search =
                            HtmlSearch::new(move |hay| terms.highlight_ranges(hay, Part::Body));
                        (MarkSource::Search(q), search)
                    })
            };
        }
        self.find_html.search.as_ref().map(|(_, s)| s.clone())
    }

    /// Gives the HTML views under `keys` what to mark and which of their matches is
    /// current. Cheap when nothing changed, so it also runs as views are made.
    pub(super) fn sync_html_marks(
        &mut self,
        keys: &[HtmlViewKey],
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) {
        let search = self.html_search();
        let colors = mark_colors(theme);
        let current = match self.find_matches.get(self.find_current) {
            Some(FindMatch {
                message_id,
                at: FindWhere::Html { index: Some(i) },
            }) if self.find_open => Some((message_id.as_str(), *i)),
            _ => None,
        };
        for key in keys {
            let Some(view) = self.html_views.get(key) else {
                continue;
            };
            let current = current
                .filter(|(id, _)| *id == key.message_id)
                .map(|(_, i)| i);
            view.update(cx, |v, cx| {
                v.set_find_marks(search.as_ref(), current, colors, cx)
            });
        }
    }

    /// Paints the matches (the current one stronger) in every plain-text block; while
    /// Find is closed, the words of the search the conversation was found by.
    pub(super) fn apply_find_highlights(&mut self, cx: &mut Context<Self>) {
        let theme = FilamentTheme::from_mode(self.theme_mode);
        let (all, current) = (theme.sig.opacity(0.28), theme.sig.opacity(0.6));
        let current_match = self.find_matches.get(self.find_current).cloned();
        let keys: Vec<String> = self.plain_views.keys().cloned().collect();
        for key in keys {
            let message_id = key.split('|').next().unwrap_or("").to_string();
            let views = self.plain_views[&key].clone();
            for (position, view) in views.iter().enumerate() {
                let mut ranges = Vec::new();
                let mut current_local = None;
                for m in self.find_matches.iter().filter(|m| m.message_id == message_id) {
                    if let FindWhere::Plain { view: v, range } = &m.at
                        && *v == position
                    {
                        if let Some(c) = &current_match
                            && c.message_id == m.message_id
                            && matches!(&c.at, FindWhere::Plain { view: cv, range: cr } if *cv == position && cr == range)
                        {
                            current_local = Some(ranges.len());
                        }
                        ranges.push(range.clone());
                    }
                }
                if !self.find_open {
                    ranges = self.search_body_ranges(view.read(cx).text());
                }
                view.update(cx, |v, cx| {
                    v.set_matches(ranges, current_local, all, current);
                    cx.notify();
                });
            }
        }
        let keys = self.thread_html_keys();
        self.sync_html_marks(&keys, &theme, cx);
    }

    fn scroll_to_find_match(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.find_matches.get(self.find_current).cloned() else {
            return;
        };
        let header = self
            .reader_header_children
            .iter()
            .find(|(id, _)| *id == m.message_id)
            .map(|(_, ix)| *ix);
        let viewport = self.reader_scroll.bounds();
        let target = match &m.at {
            FindWhere::Plain { view, range } => self.plain_body_views(&m.message_id).and_then(|views| {
                let v = views.get(*view)?.read(cx);
                let local = v.match_index_for(range)?;
                v.match_bounds(local)
            }),
            // Where the view drew the match: its top plus the match's rect at the view's zoom.
            FindWhere::Html { index: Some(i) } => self
                .html_view_of(&m.message_id)
                .and_then(|view| {
                    view.update(cx, |v, cx| v.reveal_find_match(*i, cx));
                    view.read(cx).find_match_bounds(*i)
                })
                .or_else(|| header.and_then(|ix| self.reader_scroll.bounds_for_item(ix))),
            FindWhere::Html { index: None } => {
                header.and_then(|ix| self.reader_scroll.bounds_for_item(ix))
            }
        };
        match target {
            Some(b) => {
                if let Some(y) = find_scroll_offset(self.reader_scroll.offset().y, viewport, b) {
                    let offset = self.reader_scroll.offset();
                    self.reader_scroll.set_offset(point(offset.x, y));
                }
            }
            None => {
                if let Some(ix) = header {
                    self.reader_scroll.scroll_to_item(ix);
                }
            }
        }
    }

    pub(super) fn render_find_bar(&self, theme: &FilamentTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.find_open {
            return None;
        }
        let active = self.active_input == ActiveInput::Find;
        let searching = self.find_html.pending.then(|| {
            self.find_html
                .started
                .is_some_and(|t| t.elapsed() >= SEARCHING_DELAY)
        });
        let count = find_count_label(
            self.find_query.is_empty(),
            self.find_matches.len(),
            self.find_current,
            searching,
        );
        // On a phone: room for the field at 360px, and buttons a finger can hit.
        let phone = self.mobile_layout;
        let button_h = theme.target(if phone { 44.0 } else { 32.0 });
        Some(
            div()
                .id("find-bar")
                .flex_shrink_0()
                .mx(px(if phone { 8.0 } else { 16.0 }))
                .mt(px(if phone { 6.0 } else { 0.0 }))
                .mb(px(6.0))
                .h(theme.sp(if phone { 48.0 } else { 36.0 }))
                .px(px(if phone { 4.0 } else { 10.0 }))
                .bg(theme.surf)
                .border_1()
                .fl_field_edge(FieldState::focused(active), theme)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(if phone { 4.0 } else { 8.0 }))
                .when(!phone, |bar| bar.child(fl_icon(Icon::Search, theme.sf(13.0), theme.mute)))
                .child(
                    div()
                        .id("find-field")
                        .flex_1()
                        .min_w_0()
                        .when(phone, |field| field.pl(px(6.0)))
                        .overflow_hidden()
                        .editor_pointer(ActiveInput::Find, cx)
                        .child(self.find_query.render_content(
                            "Find in this conversation",
                            active,
                            false,
                            false,
                            13.0,
                            18.0,
                            theme,
                        )),
                )
                .child(
                    div()
                        .text_color(theme.mute)
                        .text_size(theme.sz(12.0))
                        .whitespace_nowrap()
                        .child(count),
                )
                .child(
                    fl_button("find-prev", "Prev", None, ButtonVariant::Ghost, theme)
                        .h(button_h)
                        .on_click(cx.listener(|this, _, _, cx| this.find_step(-1, cx))),
                )
                .child(
                    fl_button("find-next", "Next", None, ButtonVariant::Ghost, theme)
                        .h(button_h)
                        .on_click(cx.listener(|this, _, _, cx| this.find_step(1, cx))),
                )
                .child(
                    fl_icon_button(
                        "find-close",
                        Icon::Close,
                        "Close",
                        Some("Esc".into()),
                        ButtonVariant::Ghost,
                        None,
                        theme,
                    )
                    .when(phone, |b| b.w(px(44.0)).h(px(44.0)))
                    .on_click(cx.listener(|this, _, _, cx| this.close_find(cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FindMatch, FindWhere, MessageHits, combine_matches, find_count_label, find_ranges,
        find_scroll_offset, keep_place,
    };
    use gpui::{Bounds, point, px, size};

    fn html(message: &str, index: usize) -> FindMatch {
        FindMatch {
            message_id: message.to_string(),
            at: FindWhere::Html { index: Some(index) },
        }
    }

    fn plain(message: &str, view: usize, start: usize) -> FindMatch {
        FindMatch {
            message_id: message.to_string(),
            at: FindWhere::Plain {
                view,
                range: start..start + 3,
            },
        }
    }

    #[test]
    fn plain_and_html_matches_follow_the_conversation() {
        let (matches, pending_at) = combine_matches(vec![
            ("a".into(), MessageHits::Plain(vec![(0, 4..7), (2, 0..3)])),
            ("b".into(), MessageHits::Html(Some(2))),
            ("c".into(), MessageHits::Unrendered(1)),
            ("d".into(), MessageHits::Plain(vec![(1, 9..12)])),
        ]);
        assert_eq!(pending_at, None);
        assert_eq!(
            matches,
            vec![
                plain("a", 0, 4),
                plain("a", 2, 0),
                html("b", 0),
                html("b", 1),
                FindMatch {
                    message_id: "c".into(),
                    at: FindWhere::Html { index: None },
                },
                plain("d", 1, 9),
            ]
        );
    }

    #[test]
    fn a_message_still_searching_marks_where_the_known_matches_stop() {
        let (matches, pending_at) = combine_matches(vec![
            ("a".into(), MessageHits::Plain(vec![(0, 0..3)])),
            ("b".into(), MessageHits::Html(None)),
            ("c".into(), MessageHits::Html(Some(1))),
            ("d".into(), MessageHits::Html(None)),
        ]);
        assert_eq!(matches, vec![plain("a", 0, 0), html("c", 0)]);
        // The first match is settled; the second may still move.
        assert_eq!(pending_at, Some(1));
        let (_, pending_at) = combine_matches(vec![("b".into(), MessageHits::Html(None))]);
        assert_eq!(pending_at, Some(0));
    }

    #[test]
    fn results_coming_in_keep_the_place_the_person_stepped_to() {
        let before = [plain("a", 0, 0), html("c", 0), html("c", 1)];
        let after = vec![
            plain("a", 0, 0),
            html("b", 0),
            html("b", 1),
            html("c", 0),
            html("c", 1),
        ];
        // Stepped to c's second match: still there.
        assert_eq!(keep_place(before.get(2), &after, true, 2), 4);
        // Not stepped: the first match.
        assert_eq!(keep_place(before.get(2), &after, false, 2), 0);
        // Gone: the same position, within the list.
        assert_eq!(keep_place(Some(&html("z", 0)), &after[..2], true, 4), 1);
        assert_eq!(keep_place(None, &[], true, 3), 0);
    }

    #[test]
    fn the_count_waits_for_html_results() {
        assert_eq!(find_count_label(true, 0, 0, None), "");
        assert_eq!(find_count_label(false, 0, 0, None), "No matches");
        assert_eq!(find_count_label(false, 12, 2, None), "3 of 12");
        // Results out: no total yet, and "Searching…" only once it takes a while.
        assert_eq!(find_count_label(false, 12, 2, Some(false)), "");
        assert_eq!(find_count_label(false, 0, 0, Some(true)), "Searching…");
    }

    #[test]
    fn stepping_scrolls_a_match_into_view_with_context_above() {
        let viewport = Bounds {
            origin: point(px(0.0), px(100.0)),
            size: size(px(800.0), px(600.0)),
        };
        let at = |y: f32| Bounds {
            origin: point(px(50.0), px(y)),
            size: size(px(60.0), px(21.0)),
        };
        // Comfortably in view: stays.
        assert_eq!(find_scroll_offset(px(-300.0), viewport, at(400.0)), None);
        // Below the fold (an HTML match: the view's top plus the rect's y times its
        // zoom): brought up to 120 px under the top.
        assert_eq!(
            find_scroll_offset(px(-300.0), viewport, at(900.0)),
            Some(px(-980.0))
        );
        // Above it: brought down.
        assert_eq!(
            find_scroll_offset(px(-300.0), viewport, at(110.0)),
            Some(px(-190.0))
        );
    }

    #[test]
    fn matches_ignore_case_and_do_not_overlap() {
        assert_eq!(find_ranges("Hello hello HELLO", "hello"), vec![0..5, 6..11, 12..17]);
        assert_eq!(find_ranges("aaaa", "aa"), vec![0..2, 2..4]);
        assert!(find_ranges("abc", "").is_empty());
    }

    #[test]
    fn ranges_are_byte_offsets_on_char_boundaries() {
        let hay = "Café café";
        let hits = find_ranges(hay, "CAFÉ");
        assert_eq!(hits.len(), 2);
        assert_eq!(&hay[hits[0].clone()], "Café");
        assert_eq!(&hay[hits[1].clone()], "café");
    }
}
