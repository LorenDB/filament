//! Opening the links in a document: Ctrl+click, Ctrl+Enter with the caret on
//! one, and "Open link" / "Copy link" in the editor's context menu (which is
//! also what a long press shows on a touchscreen). Reference links
//! (`[text][ref]`) open what their definition points at, `mailto:` links and
//! `<name@example.com>` the mail client, and links to Markdown files open in
//! Edit, at the heading a `#fragment` names. While Ctrl is held over a link,
//! it is underlined and the pointer is a hand.

use super::{ActiveInput, EditApp, display_name};
use crate::document::{DocId, read_markdown_file};
use gpui::{ClipboardItem, Context, ModifiersChangedEvent, MouseMoveEvent, Pixels, Point, Window};
use md_core::{Link, LinkTarget, anchor_offset, classify_target, file_uri, link_at, link_fragment};
use std::ops::Range;

/// The link that Ctrl is held over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LinkHover {
    doc: DocId,
    range: Range<usize>,
}

/// How much of a target a status message shows.
const NOTICE_TARGET_CHARS: usize = 60;

fn shorten(target: &str) -> String {
    if target.chars().count() <= NOTICE_TARGET_CHARS {
        return target.to_string();
    }
    let head: String = target.chars().take(NOTICE_TARGET_CHARS).collect();
    format!("{head}…")
}

impl EditApp {
    /// The link under window point `pos`, if the pointer is over one.
    pub(super) fn link_at_point(&self, pos: Point<Pixels>) -> Option<Link> {
        let editor = &self.doc.editor;
        let idx = editor.char_at_point(pos)?;
        link_at(&editor.doc, editor.buffer.as_str(), idx)
    }

    /// The link the caret is in, or just after.
    pub(super) fn link_at_caret(&self) -> Option<Link> {
        let editor = &self.doc.editor;
        link_at(&editor.doc, editor.buffer.as_str(), editor.buffer.cursor())
    }

    /// Opens the link at the caret (Ctrl+Enter, or the palette). Returns
    /// whether there was one.
    pub(super) fn open_link_at_caret(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(link) = self.link_at_caret() else {
            return false;
        };
        self.open_link(&link.target, cx);
        true
    }

    /// Ctrl+click: opens the link under the pointer. Returns whether there
    /// was one.
    pub(super) fn ctrl_click_link(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(link) = self.link_at_point(pos) else {
            return false;
        };
        window.focus(&self.focus_handle);
        self.active_input = ActiveInput::Editor;
        self.open_link(&link.target, cx);
        true
    }

    /// Underlines the link that Ctrl is held over, and shows the pointing
    /// hand there.
    fn set_link_hover(&mut self, link: Option<Link>, cx: &mut Context<Self>) {
        let hover = link.map(|link| LinkHover {
            doc: self.doc.id,
            range: link.range,
        });
        if self.link_hover != hover {
            self.link_hover = hover;
            cx.notify();
        }
    }

    /// The link to underline: the one Ctrl is held over, if the text has
    /// not changed under it since.
    pub(super) fn hovered_link(&self) -> Option<Range<usize>> {
        let hover = self.link_hover.as_ref().filter(|h| h.doc == self.doc.id)?;
        let editor = &self.doc.editor;
        link_at(&editor.doc, editor.buffer.as_str(), hover.range.start)
            .filter(|link| link.range == hover.range)
            .map(|link| link.range)
    }

    /// The pointer left the editor.
    pub(super) fn on_editor_hover(
        &mut self,
        hovered: &bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !*hovered {
            self.set_link_hover(None, cx);
        }
    }

    pub(super) fn on_editor_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let link = (event.modifiers.control && event.pressed_button.is_none())
            .then(|| self.link_at_point(event.position))
            .flatten();
        self.set_link_hover(link, cx);
    }

    pub(super) fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let link = event
            .modifiers
            .control
            .then(|| self.link_at_point(window.mouse_position()))
            .flatten();
        self.set_link_hover(link, cx);
    }

    pub(super) fn copy_link(&mut self, target: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(target.to_string()));
        self.set_notice("Copied link", cx);
    }

    /// Opens `target` as written in the document: a web address or the like
    /// with the platform (the portal, in a Flatpak), a Markdown file in
    /// Edit, any other file with the platform, a heading by moving to it.
    pub(super) fn open_link(&mut self, target: &str, cx: &mut Context<Self>) {
        let base = self
            .doc
            .path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|p| p.to_path_buf());
        match classify_target(target, base.as_deref()) {
            Some(LinkTarget::Url(url)) => {
                self.set_notice(format!("Opening {}", shorten(&url)), cx);
                cx.open_url(&url);
            }
            Some(LinkTarget::Path { path, markdown }) => {
                if !path.exists() {
                    self.set_notice(format!("{} does not exist", display_name(&path)), cx);
                } else if markdown && path.is_file() && read_markdown_file(&path).is_ok() {
                    let opened = crate::workspace::normalize_path(&path);
                    self.open_path(path, cx);
                    if let Some(anchor) = link_fragment(target)
                        && self.doc.path.as_deref() == Some(opened.as_path())
                    {
                        self.go_to_anchor(&anchor, cx);
                    }
                } else {
                    self.set_notice(format!("Opening {}", display_name(&path)), cx);
                    cx.open_url(&file_uri(&path));
                }
            }
            Some(LinkTarget::Anchor(anchor)) => self.go_to_anchor(&anchor, cx),
            None if target.trim().is_empty() => {}
            None if base.is_none() => self.set_notice(
                "Save the document first: this link is relative to its folder",
                cx,
            ),
            None => self.set_notice(format!("Cannot open {}", shorten(target)), cx),
        }
    }

    /// Moves to the heading in the active document that `anchor` names.
    fn go_to_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        match anchor_offset(&self.doc.editor.doc.outline, anchor) {
            Some(offset) => {
                let line = self.doc.editor.line_index_for_byte(offset);
                self.doc.editor.jump_to_line(line);
                self.active_input = ActiveInput::Editor;
                cx.notify();
            }
            None => self.set_notice(format!("No heading “{}”", shorten(anchor)), cx),
        }
    }
}
