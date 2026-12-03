//! Find in message: a search bar over the open conversation. Matches in plain-text
//! messages are highlighted and scrolled to; a rendered HTML message is searched through
//! its text and the search scrolls to that message. A message whose hidden quoted history
//! holds a match shows it while that search lasts, and keeps it shown once Find closes.

use super::*;
use std::ops::Range;

#[derive(Clone)]
pub(super) enum FindWhere {
    /// In block `view` of the message's plain-text blocks.
    Plain { view: usize, range: Range<usize> },
    /// In a message shown as rendered HTML (no highlight, scrolls to the message).
    Html,
}

#[derive(Clone)]
pub(super) struct FindMatch {
    pub message_id: String,
    pub at: FindWhere,
}

/// Case-insensitive, non-overlapping byte ranges of `needle` in `hay`.
pub(super) fn find_ranges(hay: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    // Lowercasing can change byte lengths, so match on chars and map back.
    let hay_chars: Vec<(usize, char)> = hay.char_indices().collect();
    let needle: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay_chars.len() {
        if needle.iter().enumerate().all(|(k, n)| lower(hay_chars[i + k].1) == *n) {
            let start = hay_chars[i].0;
            let last = hay_chars[i + needle.len() - 1];
            out.push(start..last.0 + last.1.len_utf8());
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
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
        let mut found: Vec<FindMatch> = Vec::new();
        let needle = self.find_query.as_str().to_string();
        self.open_quotes_for_find(&needle, cx);
        let Some(thread) = self
            .selected_thread_id
            .as_deref()
            .and_then(|id| self.store.threads.iter().find(|t| t.id == id))
        else {
            self.find_matches.clear();
            return;
        };
        if !needle.is_empty() {
            for msg in &thread.messages {
                if self.collapsed_messages.contains(&msg.id) {
                    continue;
                }
                if self.config.prefer_html && msg.raw_html.is_some() {
                    for _ in find_ranges(&msg.plain_text(), &needle) {
                        found.push(FindMatch {
                            message_id: msg.id.clone(),
                            at: FindWhere::Html,
                        });
                    }
                } else if let Some(views) = self.plain_body_views(&msg.id) {
                    for (view, v) in views.iter().enumerate() {
                        for range in find_ranges(v.read(cx).text(), &needle) {
                            found.push(FindMatch {
                                message_id: msg.id.clone(),
                                at: FindWhere::Plain { view, range },
                            });
                        }
                    }
                }
            }
        }
        self.find_matches = found;
        self.apply_find_highlights(cx);
        self.scroll_to_find_match(cx);
    }

    pub(super) fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.find_matches.len();
        if n == 0 {
            return;
        }
        self.find_current = (self.find_current as isize + delta).rem_euclid(n as isize) as usize;
        self.apply_find_highlights(cx);
        self.scroll_to_find_match(cx);
        cx.notify();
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
            FindWhere::Html => header.and_then(|ix| self.reader_scroll.bounds_for_item(ix)),
        };
        match target {
            Some(b) if b.top() < viewport.top() + px(40.0) || b.bottom() > viewport.bottom() - px(40.0) => {
                let offset = self.reader_scroll.offset();
                self.reader_scroll
                    .set_offset(point(offset.x, offset.y + (viewport.top() + px(120.0) - b.top())));
            }
            Some(_) => {}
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
        let count = if self.find_query.is_empty() {
            String::new()
        } else if self.find_matches.is_empty() {
            "No matches".to_string()
        } else {
            format!("{} of {}", self.find_current + 1, self.find_matches.len())
        };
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
                .border_color(if active { theme.sig } else { theme.line })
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
    use super::find_ranges;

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
