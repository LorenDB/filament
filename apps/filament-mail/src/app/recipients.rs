//! The composer's To, Cc and Bcc fields as chips. An address ended with a comma,
//! a semicolon, Enter or Tab, picked from the suggestions, or pasted, shows as a
//! chip; what is still being typed after the last one stays text. A field left
//! for another one turns everything in it into chips, so a reply, a restored
//! draft or a `mailto:` link opens with chips too.
//!
//! The field's `TextBuffer` keeps the comma-separated list, as drafts, replies
//! and sending read it; the chips are drawn from the part before the last
//! separator. Selecting a chip selects its text, so undo, copy and the input
//! method see one ordinary text field.

use super::*;
use mail_core::drafts::{address_separators, parse_address_list};
use std::ops::Range;

/// One of the composer's recipient fields.
pub(super) fn is_recipient(input: ActiveInput) -> bool {
    matches!(
        input,
        ActiveInput::ComposeTo | ActiveInput::ComposeCc | ActiveInput::ComposeBcc
    )
}

/// An address before the field's last separator.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Chip {
    /// Where it is in the field's text, without the spaces around it.
    pub range: Range<usize>,
    /// As typed.
    pub text: String,
    pub address: Address,
    /// Why sending would refuse it, in the words Send uses.
    pub problem: Option<String>,
}

impl Chip {
    fn new(text: &str, range: Range<usize>) -> Self {
        let entry = text[range.clone()].to_string();
        let address = parse_address_list(&entry)
            .into_iter()
            .next()
            .unwrap_or_else(|| Address::from_email(entry.clone()));
        let problem = problem(&entry, &address);
        Self {
            range,
            text: entry,
            address,
            problem,
        }
    }

    /// What the chip says: the name, else the address (or the text, when it is none).
    pub fn label(&self) -> String {
        match (&self.problem, self.address.name.as_deref()) {
            (None, Some(name)) if !name.trim().is_empty() => name.trim().to_string(),
            (None, _) => self.address.email.clone(),
            (Some(_), _) => self.text.clone(),
        }
    }

    /// The whole address, or what is wrong with it.
    pub fn tooltip(&self) -> String {
        match &self.problem {
            Some(problem) => problem.clone(),
            None => self.address.display_full(),
        }
    }
}

/// Why sending would refuse `entry`: R17's words, and a hint where one helps.
fn problem(entry: &str, address: &Address) -> Option<String> {
    if mail_core::imap_smtp::invalid_recipients(entry).is_empty() {
        return None;
    }
    let hint = if !entry.contains('@') {
        " It has no @."
    } else if address.email.trim().contains(char::is_whitespace) {
        " An address can't have spaces in it."
    } else {
        ""
    };
    Some(format!(
        "\u{201c}{entry}\u{201d} is not an email address.{hint}"
    ))
}

/// A recipient field's text read as chips and the address still being typed.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Recipients {
    pub chips: Vec<Chip>,
    /// Where the address being typed starts: after the last separator and the
    /// spaces after it.
    pub tail_start: usize,
}

impl Recipients {
    /// The chip whose text is exactly `selection`.
    pub fn selected(&self, selection: &Range<usize>) -> Option<usize> {
        self.chips.iter().position(|c| c.range == *selection)
    }
}

pub(super) fn split(text: &str) -> Recipients {
    let mut chips = Vec::new();
    let mut start = 0;
    for sep in address_separators(text) {
        let raw = &text[start..sep];
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let lead = raw.len() - raw.trim_start().len();
            chips.push(Chip::new(text, start + lead..start + lead + trimmed.len()));
        }
        start = sep + 1;
    }
    let rest = &text[start..];
    Recipients {
        chips,
        tail_start: start + (rest.len() - rest.trim_start().len()),
    }
}

/// The address being typed, without the spaces around it.
fn tail<'a>(text: &'a str, r: &Recipients) -> &'a str {
    text[r.tail_start..].trim_end()
}

/// Whether `text` is one address sending would take.
fn is_address(text: &str) -> bool {
    let text = text.trim();
    text.contains('@')
        && address_separators(text).is_empty()
        && mail_core::imap_smtp::invalid_recipients(text).is_empty()
}

/// The field's text as it counts for drafts and for "was this edited": separators
/// and spaces at the end change nothing.
pub(super) fn canonical(text: &str) -> &str {
    text.trim_end_matches(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .trim_start()
}

/// The recipients in one short line (names, else addresses), for the phone's
/// folded envelope.
pub(super) fn summary(text: &str) -> String {
    parse_address_list(text)
        .iter()
        .map(|a| a.display_short().trim().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A change to a recipient field: `range` becomes `text`, then the selection is
/// `anchor..cursor` in the new text.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Edit {
    pub range: Range<usize>,
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
}

impl Edit {
    fn caret_at(range: Range<usize>, text: impl Into<String>, caret: usize) -> Self {
        Self {
            range,
            text: text.into(),
            cursor: caret,
            anchor: caret,
        }
    }

    fn apply(self, buf: &mut TextBuffer) {
        buf.replace_range_undoable(self.range, &self.text, self.cursor, self.anchor);
    }

    #[cfg(test)]
    fn applied(&self, text: &str) -> String {
        let mut out = text.to_string();
        out.replace_range(self.range.clone(), &self.text);
        out
    }
}

/// The address being typed becomes a chip, and typing goes on after it. Not while
/// a quoted name or angle brackets are still open: a comma there would be part of
/// the address.
pub(super) fn commit_tail(text: &str) -> Option<Edit> {
    let r = split(text);
    let typed = tail(text, &r);
    if typed.is_empty() || address_separators(&format!("{typed},")).last() != Some(&typed.len()) {
        return None;
    }
    let new = format!("{typed}, ");
    let end = r.tail_start + new.len();
    Some(Edit::caret_at(r.tail_start..text.len(), new, end))
}

/// What a typed `,` or `;` does.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum SeparatorKey {
    /// Goes in as a character: inside a quoted name or angle brackets, or over a
    /// selection that reaches into the chips.
    Insert,
    /// Nothing: there is no address before it, or a chip is selected.
    Skip,
    /// Ends the address before the caret.
    Edit(Edit),
}

pub(super) fn type_separator(text: &str, selection: Range<usize>) -> SeparatorKey {
    let r = split(text);
    if r.selected(&selection).is_some() {
        return SeparatorKey::Skip;
    }
    if selection.start < r.tail_start {
        return SeparatorKey::Insert;
    }
    let before = &text[..selection.start];
    if address_separators(&format!("{before},")).last() != Some(&before.len()) {
        return SeparatorKey::Insert;
    }
    let typed = text[r.tail_start..selection.start].trim_end();
    if typed.is_empty() {
        return SeparatorKey::Skip;
    }
    let at = r.tail_start + typed.len();
    SeparatorKey::Edit(Edit::caret_at(at..selection.end, ", ", at + 2))
}

/// Takes chip `i` out with the separator after it. The caret stays where it was in
/// the text that is left; with none (`None`), it goes to the end.
pub(super) fn remove_chip(text: &str, r: &Recipients, i: usize, caret: Option<usize>) -> Edit {
    let chip = &r.chips[i];
    let end = r
        .chips
        .get(i + 1)
        .map_or(r.tail_start, |next| next.range.start);
    let removed = end - chip.range.start;
    let caret = match caret {
        Some(c) if c >= end => c - removed,
        Some(c) if c <= chip.range.start => c,
        _ => text.len() - removed,
    };
    Edit::caret_at(chip.range.start..end, "", caret)
}

/// Chip `i` becomes text to edit: it moves to the end of the field, after what was
/// being typed (which becomes a chip of its own).
pub(super) fn edit_chip(text: &str, r: &Recipients, i: usize) -> Edit {
    let mut entries: Vec<&str> = r
        .chips
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .map(|(_, c)| c.text.as_str())
        .collect();
    let typing = tail(text, r);
    if !typing.is_empty() {
        entries.push(typing);
    }
    let mut new = entries.join(", ");
    if !new.is_empty() {
        new.push_str(", ");
    }
    new.push_str(&r.chips[i].text);
    let end = new.len();
    Edit::caret_at(0..text.len(), new, end)
}

/// Text pasted over `selection`: a list (commas, semicolons, or one address a line)
/// becomes chips, and so does a single whole address. Returns the field's new text,
/// with the caret to go at its end, or `None` to paste it as plain text.
pub(super) fn paste(text: &str, selection: Range<usize>, pasted: &str) -> Option<String> {
    let pasted = pasted
        .trim()
        .replace("\r\n", "\n")
        .replace(['\n', '\r', '\t'], ",");
    let joined = format!(
        "{}{pasted}{}",
        &text[..selection.start],
        &text[selection.end..]
    );
    let list = !address_separators(&pasted).is_empty();
    let r = split(&joined);
    let typing = tail(&joined, &r);
    let whole = is_address(typing);
    if !list && !whole {
        return None;
    }
    let mut entries: Vec<&str> = r.chips.iter().map(|c| c.text.as_str()).collect();
    if whole {
        entries.push(typing);
    }
    let mut out = entries.join(", ");
    if !out.is_empty() {
        out.push_str(", ");
    }
    if !whole {
        out.push_str(typing);
    }
    Some(out)
}

/// What Copy and Cut put on the clipboard: the selection without the separator
/// after the last address.
pub(super) fn copy_text(selected: &str) -> &str {
    canonical(selected)
}

/// Scroll positions and the forgotten addresses, kept for the recipient fields.
pub(super) struct RecipientUi {
    /// Each field scrolls once it holds more than three rows of chips.
    scroll: [ScrollHandle; 3],
    /// Addresses not to suggest, read on first use.
    pub forgotten: RefCell<Option<mail_core::contacts::ForgottenAddresses>>,
    /// What the cached contacts were gathered from: conversations, messages, and the
    /// newest message's date. New mail or a sent message changes it.
    pub contacts_from: Cell<(usize, usize, i64)>,
}

impl Default for RecipientUi {
    fn default() -> Self {
        Self {
            scroll: [
                ScrollHandle::new(),
                ScrollHandle::new(),
                ScrollHandle::new(),
            ],
            forgotten: RefCell::new(None),
            contacts_from: Cell::new((0, 0, 0)),
        }
    }
}

impl RecipientUi {
    fn scroll(&self, input: ActiveInput) -> &ScrollHandle {
        &self.scroll[match input {
            ActiveInput::ComposeCc => 1,
            ActiveInput::ComposeBcc => 2,
            _ => 0,
        }]
    }
}

const FIELDS: [ActiveInput; 3] = [
    ActiveInput::ComposeTo,
    ActiveInput::ComposeCc,
    ActiveInput::ComposeBcc,
];

impl MailApp {
    fn recipient_selection(&self, input: ActiveInput) -> Range<usize> {
        self.buffer_for(input)
            .map(|b| b.cursor().min(b.anchor())..b.cursor().max(b.anchor()))
            .unwrap_or_default()
    }

    fn apply_recipient_edit(&mut self, input: ActiveInput, edit: Edit, cx: &mut Context<Self>) {
        if let Some(buf) = self.buffer_for_mut(input) {
            edit.apply(buf);
        }
        self.after_input_edit(input, cx);
    }

    /// Before each frame: the recipient fields not being typed in hold chips only.
    pub(super) fn seal_recipient_fields(&mut self) {
        if !self.compose_open {
            return;
        }
        for input in FIELDS {
            if input == self.active_input {
                continue;
            }
            if let Some(buf) = self.buffer_for_mut(input)
                && let Some(edit) = commit_tail(buf.as_str())
            {
                edit.apply(buf);
            }
        }
    }

    /// After an edit or a caret move: a caret left among the chips goes back to
    /// where typing goes, and the field shows its last row.
    pub(super) fn settle_recipient_field(&mut self, input: ActiveInput) {
        let Some(buf) = self.buffer_for_mut(input) else {
            return;
        };
        let r = split(buf.as_str());
        if buf.cursor() == buf.anchor() && buf.cursor() < r.tail_start {
            buf.move_to(r.tail_start, false);
        }
        if buf.cursor() >= r.tail_start {
            self.recipients.scroll(input).scroll_to_bottom();
        }
    }

    fn select_recipient_chip(&mut self, input: ActiveInput, i: usize, cx: &mut Context<Self>) {
        self.active_input = input;
        if let Some(buf) = self.buffer_for_mut(input) {
            let r = split(buf.as_str());
            if let Some(chip) = r.chips.get(i) {
                buf.select_range(chip.range.start, chip.range.end);
            }
        }
        cx.notify();
    }

    fn remove_recipient_chip(
        &mut self,
        input: ActiveInput,
        i: usize,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(buf) = self.buffer_for(input) else {
            return;
        };
        let text = buf.as_str();
        let r = split(text);
        if i >= r.chips.len() {
            return;
        }
        // From the keyboard the caret goes back to the end; a click on × leaves it.
        let caret = (!keyboard && buf.cursor() == buf.anchor()).then_some(buf.cursor());
        let edit = remove_chip(text, &r, i, caret);
        self.apply_recipient_edit(input, edit, cx);
    }

    fn edit_recipient_chip(&mut self, input: ActiveInput, i: usize, cx: &mut Context<Self>) {
        let Some(buf) = self.buffer_for(input) else {
            return;
        };
        let text = buf.as_str();
        let r = split(text);
        if i >= r.chips.len() {
            return;
        }
        let edit = edit_chip(text, &r, i);
        self.active_input = input;
        self.apply_recipient_edit(input, edit, cx);
    }

    fn move_recipient_caret(&mut self, input: ActiveInput, to: usize, cx: &mut Context<Self>) {
        if let Some(buf) = self.buffer_for_mut(input) {
            buf.move_to(to, false);
        }
        cx.notify();
    }

    /// Pastes the clipboard into a recipient field, a list as chips. Returns false
    /// when it is nothing of the kind, for the field to paste as usual.
    pub(super) fn paste_recipients(&mut self, input: ActiveInput, cx: &mut Context<Self>) -> bool {
        if !is_recipient(input) {
            return false;
        }
        let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return false;
        };
        let selection = self.recipient_selection(input);
        let Some(buf) = self.buffer_for_mut(input) else {
            return false;
        };
        let Some(new) = paste(buf.as_str(), selection, &pasted) else {
            return false;
        };
        let len = buf.as_str().len();
        let end = new.len();
        buf.replace_range_undoable(0..len, &new, end, end);
        self.after_input_edit(input, cx);
        true
    }

    /// An input method about to type while a chip is selected types after the
    /// chips instead, as keys do.
    pub(super) fn recipient_before_ime(&mut self, replaces_selection: bool) {
        let input = self.active_input;
        if !replaces_selection || !is_recipient(input) {
            return;
        }
        let selection = self.recipient_selection(input);
        if let Some(buf) = self.buffer_for_mut(input)
            && buf.marked_range().is_none()
            && split(buf.as_str()).selected(&selection).is_some()
        {
            let end = buf.as_str().len();
            buf.move_to(end, false);
        }
    }

    /// Keys a recipient field handles before its text does: Backspace and arrows
    /// onto the chips, Delete, Enter and Esc on a selected chip, a comma or Enter
    /// ending an address, and copy, cut and paste of whole addresses. Returns
    /// whether the key was used.
    pub(super) fn recipient_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let input = self.active_input;
        if !is_recipient(input) {
            return false;
        }
        let Some(buf) = self.buffer_for(input) else {
            return false;
        };
        let key = ks.key.as_str();
        let m = ks.modifiers;
        let ctrl = m.control || m.platform;
        let plain = !ctrl && !m.alt && !m.shift;
        let text = buf.as_str().to_string();
        let end = text.len();
        let r = split(&text);
        let selection = self.recipient_selection(input);
        let chip = r.selected(&selection);
        let typed = ks
            .key_char
            .as_deref()
            .filter(|c| !ctrl && !m.alt && !c.chars().all(char::is_control));

        let used = 'used: {
            // Copy and Cut leave out the separator after the last address.
            if !selection.is_empty()
                && ((ctrl && matches!(key, "c" | "x")) || (ctrl && !m.shift && key == "insert"))
            {
                let copied = copy_text(&text[selection.clone()]).to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(copied));
                if key == "x" {
                    match chip {
                        Some(i) => self.remove_recipient_chip(input, i, true, cx),
                        None => {
                            if let Some(buf) = self.buffer_for_mut(input) {
                                buf.delete_selection();
                            }
                            self.after_input_edit(input, cx);
                        }
                    }
                }
                break 'used true;
            }
            if (ctrl && !m.shift && key == "v") || (m.shift && !ctrl && key == "insert") {
                break 'used self.paste_recipients(input, cx);
            }
            if let Some(i) = chip {
                match key {
                    "backspace" | "delete" => self.remove_recipient_chip(input, i, true, cx),
                    "left" if !m.shift => {
                        self.select_recipient_chip(input, i.saturating_sub(1), cx)
                    }
                    "right" if !m.shift && i + 1 < r.chips.len() => {
                        self.select_recipient_chip(input, i + 1, cx)
                    }
                    "right" if !m.shift => self.move_recipient_caret(input, r.tail_start, cx),
                    "home" if !m.shift => self.select_recipient_chip(input, 0, cx),
                    "end" | "escape" if !m.shift => self.move_recipient_caret(input, end, cx),
                    "enter" if plain => self.edit_recipient_chip(input, i, cx),
                    _ => {
                        // Typing goes after the chips, not over the selected one.
                        if typed.is_some() {
                            self.move_recipient_caret(input, end, cx);
                        }
                        break 'used false;
                    }
                }
                break 'used true;
            }
            let at_tail_start = selection.is_empty() && selection.start <= r.tail_start;
            if at_tail_start && !r.chips.is_empty() && !m.shift {
                let last = r.chips.len() - 1;
                match key {
                    "backspace" | "left" => {
                        self.select_recipient_chip(input, last, cx);
                        break 'used true;
                    }
                    "w" if ctrl => {
                        self.select_recipient_chip(input, last, cx);
                        break 'used true;
                    }
                    "home" if !ctrl => break 'used true,
                    _ => {}
                }
            }
            if key == "home" && plain && selection.start > r.tail_start {
                self.move_recipient_caret(input, r.tail_start, cx);
                break 'used true;
            }
            if let Some(c) = typed
                && (c == "," || c == ";")
            {
                match type_separator(&text, selection.clone()) {
                    SeparatorKey::Insert => break 'used false,
                    SeparatorKey::Skip => break 'used true,
                    SeparatorKey::Edit(edit) => {
                        self.apply_recipient_edit(input, edit, cx);
                        break 'used true;
                    }
                }
            }
            // Enter or Tab after a whole address makes it a chip. Enter then stays
            // for the next address; Tab goes on to the next field.
            if plain
                && matches!(key, "enter" | "tab")
                && selection.start >= r.tail_start
                && is_address(tail(&text, &r))
                && let Some(edit) = commit_tail(&text)
            {
                self.apply_recipient_edit(input, edit, cx);
                break 'used key == "enter";
            }
            false
        };
        if used {
            cx.stop_propagation();
            cx.notify();
        }
        used
    }

    /// A To, Cc or Bcc field: a chip for each address, then the one being typed.
    /// It grows to three rows of chips, then scrolls.
    pub(super) fn render_recipient_field(
        &self,
        input: ActiveInput,
        placeholder: &'static str,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(buf) = self.buffer_for(input) else {
            return div().into_any_element();
        };
        let active = self.active_input == input;
        let r = split(buf.as_str());
        let selection = self.recipient_selection(input);
        let chip_h = theme.sp(if theme.touch { 32.0 } else { 24.0 });
        let (gap, pad) = (px(4.0), px(6.0));
        let max_h = chip_h * 3.0 + gap * 2.0 + pad * 2.0;
        let mut body = div()
            .id(SharedString::from(format!("recipients-{input:?}")))
            .py(pad)
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(gap);
        for (i, chip) in r.chips.iter().enumerate() {
            let selected = active
                && !selection.is_empty()
                && selection.start < chip.range.end
                && chip.range.start < selection.end;
            body =
                body.child(self.render_recipient_chip(input, i, chip, selected, chip_h, theme, cx));
        }
        body = body.child(
            div()
                .flex_1()
                .min_w(px(96.0))
                .h(chip_h)
                .flex()
                .items_center()
                .child(buf.render_from(r.tail_start, placeholder, active, 14.0, 20.0, theme)),
        );
        div()
            .id(SharedString::from(format!("recipient-field-{input:?}")))
            .flex_1()
            .min_w_0()
            .editor_pointer(input, cx)
            .context_menu(ContextTarget::Input(input), cx)
            .child(fl_yscroll_max(
                self.recipients.scroll(input),
                theme,
                SharedString::from(format!("recipients-bar-{input:?}")),
                max_h,
                body,
            ))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_recipient_chip(
        &self,
        input: ActiveInput,
        i: usize,
        chip: &Chip,
        selected: bool,
        chip_h: Pixels,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let invalid = chip.problem.is_some();
        let (bg, fg, edge) = match (invalid, selected) {
            (false, false) => (theme.surf2, theme.ink, theme.line2),
            // Selected: filled, so it can't be taken for an invalid one.
            (false, true) => (theme.ink, theme.bg, theme.ink),
            (true, false) => (theme.danger.opacity(0.08), theme.danger, theme.danger),
            (true, true) => (theme.danger_fill, theme.on_danger, theme.danger_fill),
        };
        let hover_bg = if invalid {
            theme.danger.opacity(0.16)
        } else {
            theme.hover
        };
        let x_hover = if selected {
            fg.opacity(0.25)
        } else {
            theme.pressed
        };
        // The × is a finger's width on a phone, reaching past the chip's edges.
        let inner_h = f32::from(chip_h) - 2.0;
        let x_w = theme.target(20.0);
        let x_h = f32::from(theme.target(inner_h));
        let overhang = ((x_h - inner_h) / 2.0).max(0.0);
        let label = chip.label();
        div()
            .id(SharedString::from(format!("recipient-{input:?}-{i}")))
            .max_w(gpui::relative(1.0))
            .h(chip_h)
            .pl(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .bg(bg)
            .border_1()
            .border_color(edge)
            .text_color(fg)
            .text_size(theme.sz(13.0))
            .cursor_pointer()
            .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
            .tooltip(fl_tooltip(chip.tooltip(), None, theme))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if ev.click_count >= 2 {
                        this.edit_recipient_chip(input, i, cx);
                    } else {
                        this.select_recipient_chip(input, i, cx);
                    }
                }),
            )
            .child(
                div()
                    .min_w_0()
                    .max_w(px(240.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label.clone()),
            )
            .child(
                div()
                    .id(SharedString::from(format!("recipient-x-{input:?}-{i}")))
                    .flex_shrink_0()
                    .w(x_w)
                    .h(px(x_h))
                    .my(px(-overhang))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(x_hover))
                    .tooltip(fl_tooltip(format!("Remove {label}"), None, theme))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_recipient_chip(input, i, false, cx);
                        }),
                    )
                    .child(fl_icon(Icon::Close, theme.sf(10.0), fg)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<String> {
        split(text).chips.iter().map(Chip::label).collect()
    }

    #[test]
    fn chips_are_the_addresses_before_the_last_separator() {
        let text = "Ann Lee <ann@x.org>, \"Doe, Jo\" <jo@x.org>;bob@y.org,  half";
        let r = split(text);
        assert_eq!(labels(text), ["Ann Lee", "Doe, Jo", "bob@y.org"]);
        assert_eq!(&text[r.chips[1].range.clone()], "\"Doe, Jo\" <jo@x.org>");
        assert_eq!(r.chips[1].address, Address::new("Doe, Jo", "jo@x.org"));
        assert_eq!(&text[r.tail_start..], "half");
        assert_eq!(r.chips[0].tooltip(), "Ann Lee <ann@x.org>");

        // A comma inside a quoted name, or a quote still open, is not a separator.
        let r = split("\"Doe, J");
        assert!(r.chips.is_empty());
        assert_eq!(r.tail_start, 0);
        // Nothing typed yet, and empty entries, make no chips.
        assert_eq!(split(""), Recipients::default());
        assert_eq!(labels(" , ann@x.org,, "), ["ann@x.org"]);
        assert_eq!(split("ann@x.org, ").tail_start, 11);
    }

    #[test]
    fn invalid_entries_are_chips_that_say_why() {
        let r = split("nope, Sam <sam@x.org>, a b@x.org, ok@x.org, ");
        let problems: Vec<_> = r.chips.iter().map(|c| c.problem.clone()).collect();
        assert_eq!(problems.len(), 4);
        assert_eq!(
            problems[0].as_deref(),
            Some("\u{201c}nope\u{201d} is not an email address. It has no @.")
        );
        assert_eq!(r.chips[0].label(), "nope");
        assert!(problems[1].is_none(), "{problems:?}");
        assert!(
            problems[2]
                .as_deref()
                .unwrap()
                .ends_with("can't have spaces in it.")
        );
        assert!(problems[3].is_none());
        // An open bracket holds the commas after it: no chip, and none is forced.
        let open = "Sam <sam@x.org, ok@x.org, ";
        assert!(split(open).chips.is_empty());
        assert_eq!(commit_tail(open), None);
        // Send's own check agrees with every chip.
        for chip in &r.chips {
            let refused = !mail_core::imap_smtp::invalid_recipients(&chip.text).is_empty();
            assert_eq!(refused, chip.problem.is_some(), "{}", chip.text);
        }
    }

    #[test]
    fn a_separator_or_enter_turns_the_typed_address_into_a_chip() {
        let text = "ann@x.org";
        let SeparatorKey::Edit(edit) = type_separator(text, 9..9) else {
            panic!("a comma after an address ends it");
        };
        assert_eq!(edit.applied(text), "ann@x.org, ");
        assert_eq!((edit.cursor, edit.anchor), (11, 11));
        // In the middle of the text, what is after the caret stays to be typed on.
        let text = "ann@x.org  bob";
        let SeparatorKey::Edit(edit) = type_separator(text, 11..11) else {
            panic!();
        };
        assert_eq!(edit.applied(text), "ann@x.org, bob");
        // No empty chips; a comma in a quoted name is part of it.
        assert_eq!(type_separator("ann@x.org, ", 11..11), SeparatorKey::Skip);
        assert_eq!(type_separator("\"Doe", 4..4), SeparatorKey::Insert);
        // A selected chip doesn't take one.
        assert_eq!(type_separator("ann@x.org, bo", 0..9), SeparatorKey::Skip);

        let edit = commit_tail("a@x.org, bob@y.org ").unwrap();
        assert_eq!(edit.applied("a@x.org, bob@y.org "), "a@x.org, bob@y.org, ");
        assert_eq!(edit.cursor, 20);
        assert!(commit_tail("a@x.org, ").is_none());
    }

    #[test]
    fn chips_can_be_removed_and_edited() {
        let text = "Ann <ann@x.org>, bob@y.org, carl@z.org, da";
        let r = split(text);
        assert_eq!(r.selected(&(17..26)), Some(1));
        assert_eq!(r.selected(&(17..25)), None);
        // The middle one, by its ×: the caret keeps its place after it.
        let edit = remove_chip(text, &r, 1, Some(text.len()));
        assert_eq!(edit.applied(text), "Ann <ann@x.org>, carl@z.org, da");
        assert_eq!(edit.cursor, "Ann <ann@x.org>, carl@z.org, da".len());
        // The last one, with Backspace: the caret goes to the end.
        let edit = remove_chip(text, &r, 2, None);
        assert_eq!(edit.applied(text), "Ann <ann@x.org>, bob@y.org, da");
        assert_eq!(edit.cursor, 30);
        let edit = remove_chip("ann@x.org, ", &split("ann@x.org, "), 0, None);
        assert_eq!(edit.applied("ann@x.org, "), "");
        // Editing one moves it to the end as text, after what was being typed.
        let edit = edit_chip(text, &r, 0);
        assert_eq!(
            edit.applied(text),
            "bob@y.org, carl@z.org, da, Ann <ann@x.org>"
        );
        assert_eq!(edit.cursor, edit.text.len());
        let edit = edit_chip("ann@x.org, ", &split("ann@x.org, "), 0);
        assert_eq!(edit.applied("ann@x.org, "), "ann@x.org");
    }

    #[test]
    fn pasting_a_list_makes_chips() {
        let got = paste(
            "",
            0..0,
            "\"Doe, Jo\" <jo@x.org>, Ann <ann@x.org>\nbob@y.org",
        )
        .unwrap();
        assert_eq!(got, "\"Doe, Jo\" <jo@x.org>, Ann <ann@x.org>, bob@y.org, ");
        assert_eq!(labels(&got), ["Doe, Jo", "Ann", "bob@y.org"]);
        // A single whole address too, after the chips there are.
        assert_eq!(
            paste("a@x.org, ", 9..9, " b@y.org ").unwrap(),
            "a@x.org, b@y.org, "
        );
        // A list whose last entry is unfinished leaves it to type on.
        assert_eq!(paste("", 0..0, "a@x.org; bo").unwrap(), "a@x.org, bo");
        // Anything else is pasted as text.
        assert_eq!(paste("Ann ", 4..4, "Lee"), None);
        // The list it makes reads back the same.
        let list = parse_address_list(&got);
        assert_eq!(mail_core::drafts::format_address_list(&list) + ", ", got);
    }

    #[test]
    fn the_text_round_trips_and_copies_without_a_trailing_separator() {
        let list = vec![
            Address::new("Doe, Jo", "jo@x.org"),
            Address::new("Ann", "ann@x.org"),
            Address::from_email("bob@y.org"),
        ];
        let text = mail_core::drafts::format_address_list(&list);
        // A restored draft, once the field is left, becomes chips only.
        let sealed = commit_tail(&text).unwrap().applied(&text);
        assert_eq!(split(&sealed).chips.len(), 3);
        assert_eq!(parse_address_list(&sealed), list);
        assert_eq!(canonical(&sealed), text);
        assert_eq!(copy_text(&sealed), text);
        assert_eq!(canonical("  a@x.org ;, "), "a@x.org");
        assert_eq!(summary(&sealed), "Doe, Jo, Ann, bob@y.org");
    }
}
