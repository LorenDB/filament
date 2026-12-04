//! Quoted history in the reader: the earlier mail a reply repeats below itself is
//! hidden behind "Show quoted text", per message, for as long as the conversation
//! stays open. Plain text is split with `mail_core::quotes`; an HTML view leaves its
//! history out on the render worker (`html_view::QuoteMode`). A forward is shown in
//! full. Find opens the history of a message when the search matches inside it.

use super::*;
use crate::html_view::QuoteMode;

/// Which messages of the open conversation show their quoted history.
#[derive(Default)]
pub(super) struct QuoteToggles {
    /// Opened by the person.
    shown: HashSet<String>,
    /// Opened by Find, because the search matches inside them. Recomputed as the
    /// search changes; what is open when Find closes stays open.
    found: HashSet<String>,
}

impl QuoteToggles {
    fn is_shown(&self, message_id: &str) -> bool {
        self.shown.contains(message_id) || self.found.contains(message_id)
    }

    pub(super) fn clear(&mut self) {
        self.shown.clear();
        self.found.clear();
    }

    /// Find closed: what it opened stays open.
    pub(super) fn keep_found(&mut self) {
        self.shown.extend(self.found.drain());
    }

    /// Find's search matches (`open`) or doesn't match inside `message_id`'s quoted
    /// history, as its HTML view found. Returns whether that changed anything.
    pub(super) fn set_found(&mut self, message_id: &str, open: bool) -> bool {
        if open {
            self.found.insert(message_id.to_string())
        } else {
            self.found.remove(message_id)
        }
    }
}

/// Index of the first plain-text view (an entry of `plain_views`) of block `block`.
fn plain_view_index(blocks: &[BodyBlock], block: usize) -> usize {
    blocks[..block.min(blocks.len())]
        .iter()
        .map(|b| match b {
            BodyBlock::BulletList(items) => items.len(),
            BodyBlock::Divider => 0,
            _ => 1,
        })
        .sum()
}

impl MailApp {
    /// Where `msg`'s plain-text quoted history starts (a block index), and whether
    /// it is shown.
    pub(super) fn plain_quote_section(&self, msg: &Message) -> Option<(usize, bool)> {
        if mail_core::quotes::is_forward_subject(&msg.subject) {
            return None;
        }
        let start = mail_core::quotes::trailing_quote_start(&msg.body_blocks)?;
        Some((start, self.quotes.is_shown(&msg.id)))
    }

    /// How the HTML view of `msg` treats its quoted history.
    pub(super) fn html_quote_mode(&self, msg: &Message) -> QuoteMode {
        if mail_core::quotes::is_forward_subject(&msg.subject) {
            QuoteMode::Off
        } else if self.quotes.is_shown(&msg.id) {
            QuoteMode::Show
        } else {
            QuoteMode::Hide
        }
    }

    /// The first of `msg`'s plain-text views that is hidden quoted history, if any is hidden.
    fn hidden_plain_views_from(&self, msg: &Message) -> Option<usize> {
        let (start, shown) = self.plain_quote_section(msg)?;
        (!shown).then(|| plain_view_index(&msg.body_blocks, start))
    }

    /// How many of the plain-text views under `key` (a `plain_views` key) are on
    /// screen, out of `total`: the hidden quoted history is left out.
    pub(super) fn shown_plain_views(&self, key: &str, total: usize) -> usize {
        let message_id = key.split('|').next().unwrap_or_default();
        self.selected_thread_index()
            .and_then(|i| {
                self.store.threads[i]
                    .messages
                    .iter()
                    .find(|m| m.id == message_id)
            })
            .and_then(|msg| self.hidden_plain_views_from(msg))
            .map_or(total, |from| from.min(total))
    }

    /// The plain text of `msg` above its quoted history, or `None` when it has none.
    fn text_above_quotes(msg: &Message) -> Option<String> {
        let start = mail_core::quotes::trailing_quote_start(&msg.body_blocks)?;
        let head = Message {
            body_blocks: msg.body_blocks[..start].to_vec(),
            ..Default::default()
        };
        Some(head.plain_text())
    }

    pub(super) fn toggle_quotes(&mut self, message_id: &str, cx: &mut Context<Self>) {
        if self.quotes.is_shown(message_id) {
            self.quotes.shown.remove(message_id);
            self.quotes.found.remove(message_id);
        } else {
            self.quotes.shown.insert(message_id.to_string());
        }
        // A selection may run into what is hidden now.
        if let Some(views) = self.plain_body_views(message_id).cloned() {
            for view in views {
                view.update(cx, |v, cx| {
                    if v.has_selection() {
                        v.clear_selection();
                        cx.notify();
                    }
                });
            }
        }
        self.refresh_html_views(cx);
        cx.notify();
    }

    /// Shows the quoted history of every message in the open conversation, or hides
    /// it all again when some is shown.
    pub(super) fn toggle_all_quotes(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_thread_index() else {
            return;
        };
        if self.quotes.shown.is_empty() && self.quotes.found.is_empty() {
            self.quotes.shown = self.store.threads[idx]
                .messages
                .iter()
                .map(|m| m.id.clone())
                .collect();
        } else {
            self.quotes.clear();
        }
        self.refresh_html_views(cx);
        cx.notify();
    }

    /// The text the HTML view of `msg` shows until its first tiles arrive: the
    /// message without the history the view leaves out.
    pub(super) fn html_placeholder(msg: &Message, quotes: QuoteMode) -> String {
        match quotes {
            QuoteMode::Hide => Self::text_above_quotes(msg),
            QuoteMode::Off | QuoteMode::Show => None,
        }
        .unwrap_or_else(|| Self::plain_text_of_message(msg))
    }

    /// Find: whether `total` matches of `needle` in `msg`, shown as HTML, include one
    /// inside the quoted history its view hides. The plain-text part marks where the
    /// history starts; without that mark, any match may be in it.
    fn html_match_in_hidden_quotes(
        &self,
        msg: &Message,
        needle: &str,
        total: usize,
        cx: &gpui::App,
    ) -> bool {
        if total == 0 || self.html_quote_mode(msg) != QuoteMode::Hide {
            return false;
        }
        let key = self.html_view_key(msg);
        if self
            .html_views
            .get(&key)
            .is_some_and(|v| !v.read(cx).has_quoted_history())
        {
            return false;
        }
        Self::text_above_quotes(msg)
            .is_none_or(|head| super::find::find_ranges(&head, needle).len() < total)
    }

    /// Whether `msg` has an HTML view, its quoted history shown or hidden.
    fn has_html_view(&self, msg: &Message) -> bool {
        let key = self.html_view_key(msg);
        [QuoteMode::Hide, QuoteMode::Show]
            .into_iter()
            .any(|quotes| {
                self.html_views.contains(&HtmlViewKey {
                    quotes,
                    ..key.clone()
                })
            })
    }

    /// Find: messages whose hidden quoted history holds a match of `needle`.
    /// Call with Find's own openings dropped (`quotes.found` empty); `before` holds
    /// them. An HTML message with a view keeps its opening until its view's
    /// results for `needle` decide (`MailApp::html_find_results`).
    pub(super) fn quotes_with_matches(
        &self,
        needle: &str,
        before: &HashSet<String>,
        cx: &gpui::App,
    ) -> HashSet<String> {
        let mut out = HashSet::new();
        let Some(idx) = self.selected_thread_index() else {
            return out;
        };
        if needle.is_empty() {
            return out;
        }
        for msg in &self.store.threads[idx].messages {
            if self.collapsed_messages.contains(&msg.id) {
                continue;
            }
            let hit = if self.config.prefer_html && msg.raw_html.is_some() {
                if self.has_html_view(msg) {
                    before.contains(&msg.id)
                } else {
                    let total = super::find::find_ranges(&msg.plain_text(), needle).len();
                    self.html_match_in_hidden_quotes(msg, needle, total, cx)
                }
            } else {
                match (
                    self.hidden_plain_views_from(msg),
                    self.plain_body_views(&msg.id),
                ) {
                    (Some(from), Some(views)) => views
                        .iter()
                        .skip(from)
                        .any(|v| !super::find::find_ranges(v.read(cx).text(), needle).is_empty()),
                    _ => false,
                }
            };
            if hit {
                out.insert(msg.id.clone());
            }
        }
        out
    }

    /// Opens the quoted history Find matches in (and closes what it opened for an
    /// earlier search). Returns whether anything changed.
    pub(super) fn open_quotes_for_find(&mut self, needle: &str, cx: &mut Context<Self>) -> bool {
        let before = std::mem::take(&mut self.quotes.found);
        let found = self.quotes_with_matches(needle, &before, cx);
        let changed = found != before;
        self.quotes.found = found;
        if changed {
            self.refresh_html_views(cx);
            cx.notify();
        }
        changed
    }

    /// The "Show quoted text" / "Hide quoted text" button.
    pub(super) fn render_quote_toggle(
        &self,
        message_id: &str,
        shown: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if shown {
            "Hide quoted text"
        } else {
            "Show quoted text"
        };
        let id = message_id.to_string();
        // A comfortable touch target in the phone layout.
        let height = if self.mobile_layout {
            px(44.0)
        } else {
            theme.sp(28.0)
        };
        // Quiet: a framed button in the secondary text color.
        let mut button = filament_ui::fl_button_with_leading(
            SharedString::from(format!("quoted-text-{message_id}")),
            Some(fl_icon(Icon::More, theme.sf(ICON_SIZE), theme.mute)),
            label,
            None,
            ButtonVariant::Secondary,
            theme,
        )
        .h(height)
        .px(px(10.0))
        .text_color(theme.mute)
        .text_size(theme.sz(12.0))
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_quotes(&id, cx)));
        if let Some(keys) = self.hint(Command::ToggleQuotedText) {
            button = button.tooltip(fl_tooltip(
                "Show / hide quoted text in this conversation",
                Some(keys),
                theme,
            ));
        }
        div().flex().flex_row().child(button).into_any_element()
    }

    /// The toggle under an HTML message whose view found quoted history.
    pub(super) fn html_quote_toggle(
        &self,
        msg: &Message,
        view: &Entity<BlitzHtmlView>,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mode = self.html_quote_mode(msg);
        // Just opened, the new view hasn't reported yet: the one that hid the history has.
        let hidden_view = HtmlViewKey {
            quotes: QuoteMode::Hide,
            ..self.html_view_key(msg)
        };
        let found = view.read(cx).has_quoted_history()
            || (mode == QuoteMode::Show
                && self
                    .html_views
                    .get(&hidden_view)
                    .is_some_and(|v| v.read(cx).has_quoted_history()));
        (mode != QuoteMode::Off && found).then(|| {
            div()
                .pt(px(10.0))
                .child(self.render_quote_toggle(&msg.id, mode == QuoteMode::Show, theme, cx))
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::plain_view_index;
    use mail_core::BodyBlock;

    #[test]
    fn views_count_list_items_and_skip_rules() {
        let blocks = vec![
            BodyBlock::Paragraph("a".into()),
            BodyBlock::BulletList(vec!["b".into(), "c".into()]),
            BodyBlock::Divider,
            BodyBlock::Paragraph("On Mon, 1 Jan 2025, X wrote:".into()),
            BodyBlock::Quote("d".into()),
        ];
        assert_eq!(plain_view_index(&blocks, 0), 0);
        assert_eq!(plain_view_index(&blocks, 3), 3);
        assert_eq!(plain_view_index(&blocks, 4), 4);
        assert_eq!(plain_view_index(&blocks, 9), 5);
    }
}
