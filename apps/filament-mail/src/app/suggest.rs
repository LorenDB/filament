//! Completing recipients in the composer from people already in the cache.

use super::*;
use mail_core::contacts::{self, Contact};

/// Suggestions shown under a recipient field.
const SHOWN: usize = 5;

/// The address being typed: everything after the last comma or semicolon.
fn current_token(text: &str) -> (usize, &str) {
    let start = text.rfind([',', ';']).map_or(0, |i| i + 1);
    (start, text[start..].trim_start())
}

impl MailApp {
    pub(super) fn contacts(&self) -> Arc<Vec<Contact>> {
        if let Some(cached) = self.contacts_cache.borrow().as_ref() {
            return cached.clone();
        }
        // Every address of every account, aliases too, is left out.
        let mut mine: Vec<String> = Vec::new();
        for acc in &self.store.accounts {
            mine.extend(self.store.self_emails(&acc.id));
        }
        let built = Arc::new(contacts::collect_contacts(&self.store.threads, &mine));
        *self.contacts_cache.borrow_mut() = Some(built.clone());
        built
    }

    /// Suggestions for the focused recipient field (none when another field has focus).
    pub(super) fn recipient_suggestions(&self, input: ActiveInput) -> Vec<Contact> {
        if self.suggest_hidden || self.active_input != input {
            return Vec::new();
        }
        let buffer = match input {
            ActiveInput::ComposeTo => &self.compose_to,
            ActiveInput::ComposeCc => &self.compose_cc,
            ActiveInput::ComposeBcc => &self.compose_bcc,
            _ => return Vec::new(),
        };
        let (_, typed) = current_token(buffer.as_str());
        if typed.is_empty() || typed.contains('<') {
            return Vec::new();
        }
        let already: Vec<String> = [&self.compose_to, &self.compose_cc, &self.compose_bcc]
            .iter()
            .flat_map(|b| mail_core::drafts::parse_address_list(b.as_str()))
            .map(|a| a.email)
            .collect();
        let all = self.contacts();
        contacts::suggest(&all, typed, &already, SHOWN)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Puts the highlighted suggestion in place of what was typed.
    fn accept_suggestion(&mut self, input: ActiveInput, index: usize, cx: &mut Context<Self>) {
        let picks = self.recipient_suggestions(input);
        let Some(pick) = picks.get(index.min(picks.len().saturating_sub(1))) else {
            return;
        };
        let buffer = match input {
            ActiveInput::ComposeTo => &mut self.compose_to,
            ActiveInput::ComposeCc => &mut self.compose_cc,
            ActiveInput::ComposeBcc => &mut self.compose_bcc,
            _ => return,
        };
        let (start, _) = current_token(buffer.as_str());
        let mut text = buffer.as_str()[..start].trim_end().to_string();
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&pick.as_recipient());
        text.push_str(", ");
        buffer.replace_text(text);
        self.suggest_index = 0;
        self.after_input_edit(input, cx);
    }

    /// Keys for the suggestion list: Down and Up move, Enter and Tab accept, Esc puts
    /// it away. Returns whether the key was used.
    pub(super) fn handle_suggestion_key(&mut self, key: &str, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let input = self.active_input;
        let count = self.recipient_suggestions(input).len();
        if count == 0 {
            return false;
        }
        let plain = !ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt;
        match key {
            "down" => self.suggest_index = (self.suggest_index + 1) % count,
            "up" => self.suggest_index = (self.suggest_index + count - 1) % count,
            "enter" | "tab" if plain && !ks.modifiers.shift => {
                self.accept_suggestion(input, self.suggest_index, cx);
            }
            "escape" => self.suggest_hidden = true,
            _ => return false,
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(super) fn render_suggestions(
        &self,
        input: ActiveInput,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picks = self.recipient_suggestions(input);
        if picks.is_empty() {
            return None;
        }
        let selected = self.suggest_index.min(picks.len() - 1);
        let mut list = div()
            .id(SharedString::from(format!("suggest-{input:?}")))
            .border_1()
            .border_color(theme.line2)
            .bg(theme.surf2)
            .flex()
            .flex_col();
        for (i, pick) in picks.iter().enumerate() {
            let label = pick.name.clone().unwrap_or_else(|| pick.email.clone());
            let detail = pick.name.is_some().then(|| pick.email.clone());
            list = list.child(
                div()
                    .id(SharedString::from(format!("suggest-{input:?}-{i}")))
                    .px(px(12.0))
                    // A row a finger can pick on a phone.
                    .py(px(if theme.touch { 13.0 } else { 6.0 }))
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .bg(if i == selected { theme.selected } else { gpui::transparent_black() })
                    .hover(|s| s.bg(theme.hover))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.accept_suggestion(input, i, cx);
                    }))
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.sz(13.0))
                            .child(label),
                    )
                    .children(detail.map(|d| {
                        div().text_color(theme.mute).text_size(theme.sz(12.0)).child(d)
                    })),
            );
        }
        Some(list.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::current_token;

    #[test]
    fn the_token_is_what_follows_the_last_separator() {
        assert_eq!(current_token("ann"), (0, "ann"));
        assert_eq!(current_token("ann@x.org, bo"), (10, "bo"));
        assert_eq!(current_token("ann@x.org, "), (10, ""));
        assert_eq!(current_token("a; b"), (2, "b"));
    }
}
