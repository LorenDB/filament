//! "View source": a message's raw RFC 822 text in a dialog.

use super::*;

/// The dialog shows this much of the source; Copy still takes all of it.
const SOURCE_SHOWN_BYTES: usize = 400_000;

fn head(text: &str) -> String {
    if text.len() <= SOURCE_SHOWN_BYTES {
        return text.to_string();
    }
    let mut end = SOURCE_SHOWN_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n\n… {} more bytes not shown. Copy takes the whole message.",
        &text[..end],
        text.len() - end
    )
}

impl MailApp {
    /// Opens the dialog for a message and fetches its source from the server
    /// (read-only, so the message stays unread).
    pub(super) fn open_source_view(&mut self, message_id: String, cx: &mut Context<Self>) {
        let Some((account_id, msg)) = self.store.threads.iter().find_map(|t| {
            t.messages
                .iter()
                .find(|m| m.id == message_id)
                .map(|m| (t.account_id.clone(), m.clone()))
        }) else {
            return;
        };
        self.source_view = Some(SourceView {
            message_id: message_id.clone(),
            subject: msg.subject.clone(),
            state: SourceState::Loading,
            text: String::new(),
        });
        self.active_input = ActiveInput::None;
        if self.demo_mode {
            // Sample messages are not on a server; show what they are made of.
            let text = format!(
                "From: {}\nTo: {}\nCc: {}\nSubject: {}\nDate: {}\n\n{}\n\n(Sample message: connect an account to see a real message's source.)",
                msg.from.display_full(),
                msg.to.iter().map(Address::display_full).collect::<Vec<_>>().join(", "),
                msg.cc.iter().map(Address::display_full).collect::<Vec<_>>().join(", "),
                msg.subject,
                msg.timestamp,
                Self::plain_text_of_message(&msg),
            );
            self.finish_source_view(&message_id, Ok(text), cx);
            return;
        }
        let cfg = self.config.accounts.iter().find(|a| a.id == account_id).cloned();
        let db_path = MailDb::db_path();
        let row_id = msg.id.clone();
        let job = run_blocking("view-source", move || -> Result<String, String> {
            let db = MailDb::open_read_only(&db_path).map_err(|e| format!("{e:#}"))?;
            let stored = db
                .stored_message(&row_id)
                .map_err(|e| format!("{e:#}"))?
                .ok_or("the message is no longer in the mail cache")?;
            let bytes = mail_core::report::fetch_source(cfg.as_ref(), &stored.summary)?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| app.finish_source_view(&message_id, result, cx));
        })
        .detach();
    }

    fn finish_source_view(
        &mut self,
        message_id: &str,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        let theme = FilamentTheme::from_mode(self.theme_mode).with_scale(self.zoom_scale());
        let Some(view) = self.source_view.as_mut().filter(|v| v.message_id == message_id) else {
            return;
        };
        match result {
            Ok(text) => {
                let shown = head(&text);
                let (ink, sel) = (theme.ink, theme.selection_bg);
                view.text = text;
                view.state = SourceState::Loaded(cx.new(|_| {
                    SelectableText::new(
                        shown,
                        ink,
                        sel,
                        theme.text(filament_ui::TextStep::Value).into(),
                        theme.text_leading(filament_ui::TextStep::Value).into(),
                        false,
                        true,
                    )
                }));
            }
            Err(err) => view.state = SourceState::Failed(err),
        }
        cx.notify();
    }

    pub(super) fn close_source_view(&mut self, cx: &mut Context<Self>) {
        if self.source_view.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn render_source_view(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        viewport_h: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(view) = &self.source_view else {
            return div().into_any_element();
        };
        let body: AnyElement = match &view.state {
            SourceState::Loading => div()
                .p(px(20.0))
                .text_color(theme.mute)
                .text_size(theme.sz(13.0))
                .child("Fetching the message from the server…")
                .into_any_element(),
            SourceState::Failed(err) => div()
                .p(px(20.0))
                .text_color(theme.danger)
                .text_size(theme.sz(13.0))
                .line_height(theme.sz(19.0))
                .child(format!("Could not get the source: {err}"))
                .into_any_element(),
            SourceState::Loaded(text) => {
                text.update(cx, |t, _| t.update_theme(theme.ink, theme.selection_bg));
                fl_yscroll_max(
                    &self.source_scroll,
                    theme,
                    "source-sb",
                    dialog_body_max(viewport_h, 120.0, 200.0),
                    div().id("source-body").p(px(16.0)).child(text.clone()),
                )
                .into_any_element()
            }
        };
        let can_copy = matches!(view.state, SourceState::Loaded(_));
        let subject = if view.subject.trim().is_empty() {
            "(no subject)".to_string()
        } else {
            view.subject.clone()
        };
        fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 760.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(16.0))
                    .pb(px(12.0))
                    .border_b_1()
                    .border_color(theme.line.opacity(0.45))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_color(theme.ink)
                                    .text_size(theme.sz(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Message source"),
                            )
                            .child(
                                div()
                                    .text_color(theme.mute)
                                    .text_size(theme.sz(12.5))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(subject),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .child(
                                fl_button(
                                    "btn-source-copy",
                                    "Copy",
                                    None,
                                    ButtonVariant::Secondary,
                                    theme,
                                )
                                .when(!can_copy, |b| b.opacity(0.5))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(view) = &this.source_view
                                        && matches!(view.state, SourceState::Loaded(_))
                                    {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            view.text.clone(),
                                        ));
                                        this.set_status("Copied the message source");
                                        cx.notify();
                                    }
                                })),
                            )
                            .child(
                                fl_button(
                                    "btn-source-close",
                                    "Close",
                                    None,
                                    ButtonVariant::Primary,
                                    theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.close_source_view(cx))),
                            ),
                    ),
            )
            .child(body)
            .into_any_element()
    }
}
