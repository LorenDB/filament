//! Selecting across the paragraphs of a plain-text message: a drag that starts in one
//! block and ends in another selects everything between, and starting a new selection
//! drops the old one.

use super::*;
use filament_ui::SelectableEvent;

/// A drag selection under way in one message's blocks.
#[derive(Clone)]
pub(super) struct PlainDrag {
    key: String,
    anchor_view: usize,
    anchor_index: usize,
}

impl MailApp {
    /// Hooks a freshly made block into the group for `key` (the message's blocks).
    pub(super) fn watch_plain_block(
        &mut self,
        key: String,
        position: usize,
        view: &Entity<SelectableText>,
        cx: &mut Context<Self>,
    ) {
        view.update(cx, |v, _| v.set_grouped(true));
        cx.subscribe(view, move |this, _view, ev: &SelectableEvent, cx| {
            this.on_plain_block_event(&key, position, *ev, cx);
        })
        .detach();
    }

    fn on_plain_block_event(&mut self, key: &str, position: usize, ev: SelectableEvent, cx: &mut Context<Self>) {
        self.clear_plain_selections_except(key, position, cx);
        match ev {
            SelectableEvent::Begin { index } => {
                self.plain_drag = Some(PlainDrag {
                    key: key.to_string(),
                    anchor_view: position,
                    anchor_index: index,
                });
            }
            SelectableEvent::Selected => self.plain_drag = None,
        }
    }

    /// Drops every selection in plain-text blocks but the one in block `keep` of `key`.
    fn clear_plain_selections_except(&mut self, key: &str, keep: usize, cx: &mut Context<Self>) {
        for (k, views) in &self.plain_views {
            for (i, view) in views.iter().enumerate() {
                if k == key && i == keep {
                    continue;
                }
                view.update(cx, |v, cx| {
                    if v.has_selection() {
                        v.clear_selection();
                        cx.notify();
                    }
                });
            }
        }
    }

    /// Follows the pointer during a drag that started in a plain-text block.
    pub(super) fn drag_plain_selection(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.plain_drag.clone() else {
            return;
        };
        let Some(mut views) = self.plain_views.get(&drag.key).cloned() else {
            self.plain_drag = None;
            return;
        };
        // The hidden quoted history isn't selected.
        views.truncate(self.shown_plain_views(&drag.key, views.len()).max(drag.anchor_view + 1));
        if views.is_empty() {
            return;
        }
        let bounds: Vec<Bounds<Pixels>> = views.iter().map(|v| v.read(cx).bounds()).collect();
        let lens: Vec<usize> = views.iter().map(|v| v.read(cx).len()).collect();
        // The block under the pointer; above the first or below the last, its edge; in a
        // gap between two, the start of the next.
        let end = if let Some(i) = bounds.iter().position(|b| b.contains(&pos)) {
            (i, views[i].read(cx).index_at(pos))
        } else if pos.y < bounds[0].top() {
            (0, 0)
        } else if let Some(i) = bounds.iter().position(|b| b.top() > pos.y) {
            (i, 0)
        } else {
            (views.len() - 1, lens[views.len() - 1])
        };
        let start = (drag.anchor_view, drag.anchor_index);
        let (from, to) = if start <= end { (start, end) } else { (end, start) };
        for (i, view) in views.iter().enumerate() {
            let range = if i < from.0 || i > to.0 {
                None
            } else {
                let lo = if i == from.0 { from.1 } else { 0 };
                let hi = if i == to.0 { to.1 } else { lens[i] };
                Some(lo..hi)
            };
            view.update(cx, |v, cx| {
                v.set_selection(range);
                cx.notify();
            });
        }
    }

    pub(super) fn finish_plain_drag(&mut self) {
        self.plain_drag = None;
    }

    /// The selected text across blocks, paragraphs separated by a blank line.
    pub(super) fn plain_selection_text(&self, views: &[Entity<SelectableText>], cx: &gpui::App) -> Option<String> {
        let parts: Vec<String> = views
            .iter()
            .filter_map(|v| v.read(cx).selected_text())
            .filter(|s| !s.is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}
