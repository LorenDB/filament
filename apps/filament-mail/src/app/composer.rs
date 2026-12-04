//! The composer: who a message is from and to, its subject, a formatting
//! toolbar, the message itself in the live Markdown editor Filament Edit uses,
//! attachments, and Send. On the desktop it takes over the reading pane; on a
//! phone it is a page of its own (see `phone_compose`).

use super::*;
use super::phone_compose::{PhoneComposeLayout, phone_compose_layout};
use filament_ui::{DRAG_TICK, FONT_MONO, RenderOptions};
use gpui::{Div, Keystroke, anchored, deferred};
use md_core::spell::save_personal_word_to;
use std::ops::Range;

/// Width of the envelope's label column (From, To, Subject).
const LABEL_W: f32 = 68.0;
/// Widest the message text gets, for comfortable line lengths.
const BODY_MAX_W: f32 = 760.0;
/// How many replacements a spelling menu offers.
const SPELL_SUGGESTIONS: usize = 6;

/// The toolbar's formatting buttons, in groups.
const TOOLBAR: &[&[MarkdownFormat]] = &[
    &[
        MarkdownFormat::Bold,
        MarkdownFormat::Italic,
        MarkdownFormat::Strikethrough,
        MarkdownFormat::Code,
    ],
    &[MarkdownFormat::Heading(1), MarkdownFormat::Heading(2)],
    &[
        MarkdownFormat::BulletList,
        MarkdownFormat::NumberedList,
        MarkdownFormat::TaskList,
        MarkdownFormat::Quote,
    ],
    &[MarkdownFormat::Link],
];

/// An editor for a message: Markdown without frontmatter, since an email that
/// starts with `---` has no document header, and without spell checking what
/// it quotes.
pub(super) fn new_body_editor(text: &str) -> MarkdownEditor {
    let mut editor =
        MarkdownEditor::with_options(text, md_core::AnalyzeOptions { frontmatter: false });
    // A reply's quote is the other person's writing.
    editor.check_quoted_spelling = false;
    editor
}

/// The personal word list "Add to dictionary" writes, next to the config.
fn personal_dictionary_path() -> Option<PathBuf> {
    let config = AppConfig::config_path();
    let dir = config.parent().filter(|d| !d.as_os_str().is_empty())?;
    Some(dir.join("dictionary.txt"))
}

impl MailApp {
    // ---- the message: pointer, keys, spelling ----------------------------------------

    fn compose_body_press(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.active_input = ActiveInput::ComposeBody;
        self.text_drag = None;
        self.compose_body.press(ev);
        self.ensure_spell_checker(cx);
        self.start_compose_drag_ticker(window, cx);
        cx.notify();
    }

    /// A middle click pastes the primary selection where it was clicked.
    fn compose_body_middle(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.active_input = ActiveInput::ComposeBody;
        // Read it before the click collapses a selection it may hold.
        let text = TextBuffer::primary_text(cx).filter(|t| !t.is_empty());
        match text {
            Some(text) if !self.compose_body.is_dragging() => {
                self.compose_body.paste_at(ev.position, &text);
                self.after_input_edit(ActiveInput::ComposeBody, cx);
            }
            _ => cx.notify(),
        }
    }

    /// A right click moves the caret there (or keeps the selection it is
    /// on) and opens the menu, with spelling suggestions on a misspelling.
    fn compose_body_menu(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.compose_body.is_dragging() {
            return;
        }
        let editor = &mut self.compose_body;
        if !editor.is_on_selection(ev.position) {
            let idx = editor.byte_index_for_point(ev.position);
            editor.buffer.place_cursor(idx, false);
        }
        self.open_context_menu(
            ev.position,
            ContextTarget::Input(ActiveInput::ComposeBody),
            cx,
        );
    }

    /// Ticks through a drag in the message (see [`MarkdownEditor::drag_tick`])
    /// until it ends.
    fn start_compose_drag_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.compose_drag_ticker = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(DRAG_TICK).await;
                let going = this
                    .update_in(cx, |this, window, cx| {
                        if !this.compose_body.is_dragging() {
                            return false;
                        }
                        let copy = window.modifiers().control;
                        if this.compose_body.drag_tick(window.mouse_position(), copy) {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        }));
    }

    /// Ends a drag in the message. `release` holds whether Ctrl was down when
    /// the button came up, and is `None` when the drag was abandoned.
    pub(super) fn end_compose_drag(&mut self, release: Option<bool>, cx: &mut Context<Self>) {
        self.compose_drag_ticker = None;
        match self.compose_body.end_drag(release) {
            DragEnd::Selected => self.compose_body.buffer.publish_primary(false, cx),
            DragEnd::Moved => {
                self.after_input_edit(ActiveInput::ComposeBody, cx);
                self.compose_body.buffer.publish_primary(false, cx);
            }
            DragEnd::Clicked | DragEnd::None => {}
        }
        cx.notify();
    }

    /// Formatting keys (Ctrl+B and the rest of [`MarkdownFormat::for_keystroke`])
    /// and spelling keys (Ctrl+. for suggestions, F7 and Shift+F7 for the next
    /// and previous misspelling) in the message. Returns whether `ks` was one.
    pub(super) fn compose_body_shortcut(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        if let Some(format) = MarkdownFormat::for_keystroke(ks) {
            self.apply_compose_format(format, cx);
            return true;
        }
        let m = &ks.modifiers;
        let ctrl = m.control || m.platform;
        match ks.key.as_str() {
            "." if ctrl && !m.shift && !m.alt => {
                self.spelling_at_caret(cx);
                true
            }
            "f7" if !ctrl && !m.alt => {
                self.jump_to_misspelling(!m.shift, cx);
                true
            }
            _ => false,
        }
    }

    fn apply_compose_format(&mut self, format: MarkdownFormat, cx: &mut Context<Self>) {
        self.active_input = ActiveInput::ComposeBody;
        self.compose_body.apply_format(format);
        self.after_input_edit(ActiveInput::ComposeBody, cx);
    }

    /// Loads the spelling dictionary in the background, once.
    pub(super) fn ensure_spell_checker(&mut self, cx: &mut Context<Self>) {
        if self.spell.is_some() || self.spell_requested {
            return;
        }
        self.spell_requested = true;
        let path = personal_dictionary_path();
        let task =
            cx.background_spawn(
                async move { SpellChecker::load_with_personal(None, path.as_deref()) },
            );
        cx.spawn(async move |this, cx| {
            let loaded = task.await;
            let _ = this.update(cx, |this, cx| match loaded {
                Ok(checker) => {
                    this.spell = Some(checker);
                    cx.notify();
                }
                Err(err) => log_spell_unavailable(&err),
            });
        })
        .detach();
    }

    /// The misspelled word at `byte`, with replacements for it.
    pub(super) fn misspelling_at(&self, byte: usize) -> Option<(Range<usize>, Vec<String>)> {
        let checker = self.spell.as_ref()?;
        let range = self.compose_body.misspelling_at(byte, checker)?;
        let word = &self.compose_body.buffer.as_str()[range.clone()];
        Some((range, checker.suggest(word, SPELL_SUGGESTIONS)))
    }

    /// Opens the menu for the misspelled word at `word` below it, ready for
    /// the keyboard.
    fn open_spelling_menu(&mut self, word: Range<usize>, cx: &mut Context<Self>) {
        let at = self.compose_body.buffer.byte_to_utf16(word.start);
        let Some(bounds) = self.compose_body.bounds_for_utf16(at..at) else {
            return;
        };
        self.open_context_menu(
            point(bounds.left(), bounds.bottom() + px(4.0)),
            ContextTarget::Input(ActiveInput::ComposeBody),
            cx,
        );
        if let Some(menu) = self.context_menu.as_mut() {
            menu.highlight_first();
        }
    }

    fn spell_unavailable(&mut self, cx: &mut Context<Self>) {
        self.set_status(if self.spell_requested {
            "Spell check is unavailable: no dictionary is installed"
        } else {
            "Spell check is still loading"
        });
        self.ensure_spell_checker(cx);
        cx.notify();
    }

    /// Ctrl+.: suggestions for the misspelled word at the caret.
    fn spelling_at_caret(&mut self, cx: &mut Context<Self>) {
        if self.spell.is_none() {
            self.spell_unavailable(cx);
            return;
        }
        match self.misspelling_at(self.compose_body.buffer.cursor()) {
            Some((word, _)) => self.open_spelling_menu(word, cx),
            None => {
                self.set_status("No misspelled word at the caret");
                cx.notify();
            }
        }
    }

    /// F7 / Shift+F7: selects the next (or previous) misspelled word and
    /// opens its suggestions.
    fn jump_to_misspelling(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(checker) = self.spell.as_ref() else {
            self.spell_unavailable(cx);
            return;
        };
        let buffer = &self.compose_body.buffer;
        let from = if forward {
            buffer.cursor().max(buffer.anchor())
        } else {
            buffer.cursor().min(buffer.anchor())
        };
        let Some(range) = self.compose_body.next_misspelling(from, forward, checker) else {
            self.set_status("No misspelled words");
            cx.notify();
            return;
        };
        let buffer = &mut self.compose_body.buffer;
        // Selects the word and scrolls it into view.
        buffer.move_to(range.start, false);
        buffer.move_to(range.end, true);
        self.open_spelling_menu(range, cx);
        cx.notify();
    }

    pub(super) fn replace_misspelling(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some((range, suggestions)) = self.spell_menu.take() else {
            return;
        };
        let Some(word) = suggestions.get(idx) else {
            return;
        };
        if self
            .compose_body
            .buffer
            .as_str()
            .get(range.clone())
            .is_none()
        {
            return;
        }
        let caret = range.start + word.len();
        self.compose_body
            .buffer
            .replace_range_undoable(range, word, caret, caret);
        self.active_input = ActiveInput::ComposeBody;
        self.after_input_edit(ActiveInput::ComposeBody, cx);
    }

    pub(super) fn add_misspelling_to_dictionary(&mut self, cx: &mut Context<Self>) {
        let Some((range, _)) = self.spell_menu.take() else {
            return;
        };
        let Some(word) = self
            .compose_body
            .buffer
            .as_str()
            .get(range)
            .map(str::to_string)
        else {
            return;
        };
        if let Some(checker) = self.spell.as_mut() {
            checker.accept(&word);
        }
        let saved = personal_dictionary_path()
            .ok_or_else(|| std::io::Error::other("no configuration folder"))
            .and_then(|path| save_personal_word_to(&path, &word));
        match saved {
            Ok(()) => self.set_status(format!("Added \u{201c}{word}\u{201d} to the dictionary")),
            Err(err) => self.set_error_in(
                ErrorScope::Compose,
                format!("Could not save \u{201c}{word}\u{201d} to the dictionary: {err}"),
            ),
        }
        cx.notify();
    }

    // ---- rendering -------------------------------------------------------------------

    /// The composer: a page that takes over the reading pane on the desktop
    /// (beside the rail and list) and the window on a phone, until the message is
    /// sent, saved or closed.
    pub(super) fn render_compose_modal(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        viewport_h: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A phone has the title, Back, Send and the menu in its top bar.
        let phone = self.mobile_layout;
        let mobile = phone || viewport_w < MOBILE_BREAKPOINT_WIDTH;
        let parts = if phone {
            phone_compose_layout(f32::from(viewport_h), theme.scale, self.compose_focus())
        } else {
            PhoneComposeLayout::FULL
        };
        let send_error = self
            .compose_error
            .as_ref()
            .filter(|e| e.field.is_none())
            .map(|e| {
                fl_notice(
                    NoticeKind::Error,
                    "Message not sent",
                    e.message.clone(),
                    None,
                    theme,
                )
            });
        let notices: Vec<AnyElement> = send_error
            .map(IntoElement::into_any_element)
            .into_iter()
            .chain(self.render_error_banner(ErrorScope::Compose, theme, cx))
            .collect();
        let gutter = px(if mobile { 14.0 } else { 24.0 });

        let drop_sig = theme.sig;
        let drop_bg = theme.surf2;
        div()
            .id("compose-modal-panel")
            .occlude()
            .flex()
            .flex_col()
            .overflow_hidden()
            .size_full()
            .min_h_0()
            .bg(theme.bg)
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_color(drop_sig).bg(drop_bg)
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.attach_paths_to_compose(paths.paths().to_vec(), cx);
            }))
            .when(!phone, |p| p.child(self.render_compose_header(theme, gutter, cx)))
            .when(!notices.is_empty(), |p| {
                p.child(
                    div()
                        .flex_shrink_0()
                        .px(gutter)
                        .pt(px(12.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .children(notices),
                )
            })
            .map(|p| {
                if parts.envelope {
                    p.child(self.render_envelope(parts.from, theme, gutter, cx))
                } else {
                    p.child(self.render_envelope_summary(theme, gutter, cx))
                }
            })
            .when(parts.toolbar, |p| {
                p.child(self.render_compose_toolbar(theme, gutter, mobile, cx))
            })
            .child(self.render_compose_body(theme, gutter, cx))
            .when(!self.compose_attachments.is_empty(), |p| {
                p.child(self.render_compose_attachments(theme, gutter, cx))
            })
            // A phone sends from its top bar and keeps the rest in its menu.
            .when(!phone || self.compose_discard_prompt, |p| {
                p.child(self.render_compose_footer(theme, gutter, mobile, cx))
            })
            .into_any_element()
    }

    /// Title row: what is being written, and Back to reply / Close.
    fn render_compose_header(
        &self,
        theme: &FilamentTheme,
        gutter: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let subject = self.compose_subject.as_str().trim();
        let title = if !subject.is_empty() {
            subject.to_string()
        } else {
            self.compose_kind.title().to_string()
        };
        div()
            .flex_shrink_0()
            .h(theme.sp(52.0))
            .px(gutter)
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
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(theme.ink)
                    .text_size(theme.sz(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .when(self.compose_reply_thread.is_some(), |row| {
                        row.child(
                            fl_icon_button(
                                "btn-compose-collapse",
                                Icon::Collapse,
                                "Back to reply",
                                self.hint(Command::ExpandReply),
                                ButtonVariant::Ghost,
                                None,
                                theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.collapse_reply_composer(true, cx);
                            })),
                        )
                    })
                    .child(
                        fl_icon_button(
                            "btn-compose-close",
                            Icon::Close,
                            "Close",
                            Some("Esc".into()),
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.request_close_compose(cx))),
                    ),
            )
    }

    /// From (unless `with_from` is false), To, Cc, Bcc and Subject, one labelled
    /// row each.
    fn render_envelope(
        &self,
        with_from: bool,
        theme: &FilamentTheme,
        gutter: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let show_cc = self.compose_show_cc || !self.compose_cc.is_empty();
        let show_bcc = self.compose_show_bcc || !self.compose_bcc.is_empty();

        let mut toggles = div().flex().flex_row().items_center().gap(px(2.0));
        if !show_cc {
            toggles = toggles.child(self.envelope_toggle(
                "comp-toggle-cc",
                "Cc",
                cx,
                |this| {
                    this.compose_show_cc = true;
                    this.active_input = ActiveInput::ComposeCc;
                },
                theme,
            ));
        }
        if !show_bcc {
            toggles = toggles.child(self.envelope_toggle(
                "comp-toggle-bcc",
                "Bcc",
                cx,
                |this| {
                    this.compose_show_bcc = true;
                    this.active_input = ActiveInput::ComposeBcc;
                },
                theme,
            ));
        }

        let mut col = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .when(with_from, |col| col.child(self.render_from_row(theme, gutter, cx)))
            .child(self.envelope_row(
                "To",
                ActiveInput::ComposeTo,
                Some(ComposeField::To),
                "Recipients",
                Some(toggles.into_any_element()),
                theme,
                gutter,
                cx,
            ));
        if show_cc {
            let hide = self.envelope_hide_button(
                "comp-hide-cc",
                "Remove Cc",
                cx,
                |this| {
                    this.compose_cc.clear();
                    this.compose_show_cc = false;
                },
                theme,
            );
            col = col.child(self.envelope_row(
                "Cc",
                ActiveInput::ComposeCc,
                Some(ComposeField::Cc),
                "Recipients",
                Some(hide),
                theme,
                gutter,
                cx,
            ));
        }
        if show_bcc {
            let hide = self.envelope_hide_button(
                "comp-hide-bcc",
                "Remove Bcc",
                cx,
                |this| {
                    this.compose_bcc.clear();
                    this.compose_show_bcc = false;
                },
                theme,
            );
            col = col.child(self.envelope_row(
                "Bcc",
                ActiveInput::ComposeBcc,
                Some(ComposeField::Bcc),
                "Recipients",
                Some(hide),
                theme,
                gutter,
                cx,
            ));
        }
        col.child(self.envelope_row(
            "Subject",
            ActiveInput::ComposeSubject,
            None,
            "What is this about?",
            None,
            theme,
            gutter,
            cx,
        ))
    }

    /// The From row: the sending account and address, a menu of every other address
    /// (aliases, and other accounts) when there are any.
    fn render_from_row(
        &self,
        theme: &FilamentTheme,
        gutter: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let account = self
            .store
            .accounts
            .iter()
            .position(|a| a.id == self.compose_account_id);
        let (name, email, color) = match account.map(|i| (i, &self.store.accounts[i])) {
            Some((i, acc)) => {
                let email = self
                    .compose_identity()
                    .map(|id| id.email)
                    .unwrap_or_else(|| acc.email.clone());
                (acc.label.clone(), email, theme.account_color(i))
            }
            None => ("No account".to_string(), String::new(), theme.mute),
        };
        let choosable = self.sender_choices().len() > 1;
        let button = self.compose_sender.button.clone();
        let menu_open = self
            .context_menu
            .as_ref()
            .is_some_and(|m| *m.target() == ContextTarget::ComposeFrom);
        let sender = div()
            .id("compose-from")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .ml(px(-8.0))
            .h(theme.target(30.0))
            .min_w_0()
            .relative()
            .when(menu_open, |d| d.bg(theme.hover))
            .child(div().flex_shrink_0().size(px(8.0)).bg(color))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.ink)
                    .text_size(theme.sz(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(name),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(theme.mute)
                    .text_size(theme.sz(13.0))
                    .child(email),
            )
            .when(choosable, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme.hover))
                    .active(|s| s.bg(theme.pressed))
                    .fl_focusable(theme)
                    .child(fl_icon(Icon::ChevronDown, 14.0, theme.mute))
                    .child(
                        canvas(move |bounds, _, _| button.set(Some(bounds)), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_context_menu(ev.position, ContextTarget::ComposeFrom, cx);
                        }),
                    )
                    // Enter or Space on the focused button; the pointer opens it on press.
                    .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                        if ev.is_keyboard() {
                            this.open_context_menu(ev.position(), ContextTarget::ComposeFrom, cx);
                        }
                    }))
            });
        envelope_frame("From", false, false, self.envelope_row_h(theme), theme, gutter)
            .child(div().flex_1().min_w_0().flex().items_center().child(sender))
    }

    /// One labelled text field of the envelope, with recipient suggestions
    /// floating below it and its error, if any, under it.
    #[allow(clippy::too_many_arguments)]
    fn envelope_row(
        &self,
        label: &'static str,
        input: ActiveInput,
        field: Option<ComposeField>,
        placeholder: &'static str,
        trailing: Option<AnyElement>,
        theme: &FilamentTheme,
        gutter: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.active_input == input;
        let error = self
            .compose_error
            .as_ref()
            .filter(|e| field.is_some() && e.field == field)
            .map(|e| e.message.clone());
        let buffer = self
            .buffer_for(input)
            .expect("composer fields have buffers");
        let text_field = if recipients::is_recipient(input) {
            self.render_recipient_field(input, placeholder, theme, cx)
        } else {
            div()
                .id(SharedString::from(format!("compose-field-{label}")))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .editor_pointer(input, cx)
                .context_menu(ContextTarget::Input(input), cx)
                .child(buffer.render_content(placeholder, active, false, false, 14.0, 20.0, theme))
                .into_any_element()
        };
        let suggestions = self.render_suggestions(input, theme, cx).map(|list| {
            // Floats over the rows below instead of pushing them down.
            div()
                .absolute()
                .left(gutter + px(LABEL_W))
                .bottom_0()
                .child(
                    deferred(anchored().child(div().min_w(px(320.0)).occlude().child(list)))
                        .with_priority(1),
                )
        });
        div()
            .relative()
            .flex()
            .flex_col()
            .child(
                envelope_frame(
                    label,
                    active,
                    error.is_some(),
                    self.envelope_row_h(theme),
                    theme,
                    gutter,
                )
                .child(text_field)
                .children(trailing),
            )
            .children(suggestions)
            .children(error.map(|message| {
                div()
                    .px(gutter)
                    .pl(gutter + px(LABEL_W))
                    .py(px(6.0))
                    .text_color(theme.danger)
                    .text_size(theme.sz(13.0))
                    .child(message)
            }))
    }

    fn envelope_toggle(
        &self,
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
        show: impl Fn(&mut Self) + 'static,
        theme: &FilamentTheme,
    ) -> impl IntoElement {
        div()
            .id(id)
            .px(px(if self.mobile_layout { 10.0 } else { 8.0 }))
            .h(theme.target(32.0))
            .flex()
            .items_center()
            .text_color(theme.mute)
            .text_size(theme.sz(13.0))
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover).text_color(theme.ink))
            .active(|s| s.bg(theme.pressed))
            .tooltip(fl_tooltip(format!("Add {label} recipients"), None, theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                show(this);
                cx.notify();
            }))
            .child(label)
    }

    fn envelope_hide_button(
        &self,
        id: &'static str,
        tip: &'static str,
        cx: &mut Context<Self>,
        hide: impl Fn(&mut Self) + 'static,
        theme: &FilamentTheme,
    ) -> AnyElement {
        fl_icon_button(
            id,
            Icon::Close,
            tip,
            None,
            ButtonVariant::Ghost,
            None,
            theme,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            hide(this);
            if matches!(
                this.active_input,
                ActiveInput::ComposeCc | ActiveInput::ComposeBcc
            ) {
                this.active_input = ActiveInput::ComposeTo;
            }
            this.autosave_compose_soon(cx);
            cx.notify();
        }))
        .into_any_element()
    }

    /// Formatting buttons on the left (Markdown only), and the format switch.
    fn render_compose_toolbar(
        &self,
        theme: &FilamentTheme,
        gutter: Pixels,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let markdown = self.compose_rich_html;
        let mut buttons = div().flex().flex_row().items_center().gap(px(2.0));
        if markdown {
            for (g, group) in TOOLBAR.iter().enumerate() {
                if g > 0 {
                    buttons =
                        buttons.child(div().w(px(1.0)).h(px(16.0)).mx(px(6.0)).bg(theme.line));
                }
                for &format in group.iter() {
                    buttons = buttons.child(self.format_button(format, theme, cx));
                }
            }
        } else {
            buttons = buttons.child(
                div()
                    .text_color(theme.mute)
                    .text_size(theme.sz(13.0))
                    .whitespace_nowrap()
                    .child("Plain text: sent exactly as typed"),
            );
        }
        // On a phone the buttons stay on one row and scroll sideways; on the
        // desktop a narrow pane wraps them.
        let buttons = if mobile {
            div()
                .id("compose-toolbar")
                .flex_1()
                .min_w_0()
                .overflow_x_scroll()
                .child(buttons.flex_none())
                .into_any_element()
        } else {
            buttons.flex_1().min_w_0().flex_wrap().into_any_element()
        };
        let switch = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .border_1()
            .border_color(theme.line)
            .child(self.format_switch_option(
                "fmt-markdown",
                if mobile { "MD" } else { "Markdown" },
                true,
                theme,
                cx,
            ))
            .child(self.format_switch_option(
                "fmt-plain",
                if mobile { "Plain" } else { "Plain text" },
                false,
                theme,
                cx,
            ));
        div()
            .flex_shrink_0()
            .px(gutter)
            .py(px(if self.mobile_layout { 2.0 } else { 8.0 }))
            .when(self.mobile_layout, |bar| bar.min_h(theme.sp(44.0)))
            .border_b_1()
            .border_color(theme.line.opacity(0.45))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .child(buttons)
            .child(switch)
    }

    fn format_switch_option(
        &self,
        id: &'static str,
        label: &'static str,
        markdown: bool,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let on = self.compose_rich_html == markdown;
        let tip = if markdown {
            "Write in Markdown; the message is sent formatted, with the Markdown as its plain-text version"
        } else {
            "Send plain text only"
        };
        div()
            .id(id)
            .px(px(10.0))
            .h(theme.target(32.0))
            .flex()
            .items_center()
            .text_size(theme.sz(12.5))
            .when(on, |d| d.bg(theme.surf2).text_color(theme.ink))
            .when(!on, |d| {
                d.text_color(theme.mute)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover).text_color(theme.ink))
                    .active(|s| s.bg(theme.pressed))
            })
            .tooltip(fl_tooltip(tip, None, theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.compose_rich_html != markdown {
                    this.compose_rich_html = markdown;
                    this.autosave_compose_soon(cx);
                    cx.notify();
                }
            }))
            .child(label)
    }

    /// A toolbar button that applies `format` to the message.
    fn format_button(
        &self,
        format: MarkdownFormat,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let glyph = div().text_color(theme.ink).text_size(theme.sz(14.0));
        let glyph = match format {
            MarkdownFormat::Bold => glyph.font_weight(FontWeight::BOLD).child("B"),
            MarkdownFormat::Italic => glyph.italic().child("I"),
            MarkdownFormat::Strikethrough => glyph.line_through().child("S"),
            MarkdownFormat::Code => glyph
                .font_family(FONT_MONO)
                .text_size(theme.sz(12.5))
                .child("</>"),
            MarkdownFormat::Heading(level) => glyph
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(theme.sz(13.0))
                .child(format!("H{level}")),
            MarkdownFormat::BulletList => glyph.child(list_glyph("•", theme)),
            MarkdownFormat::NumberedList => glyph.child(list_glyph("1.", theme)),
            MarkdownFormat::TaskList => glyph.child(list_glyph("☐", theme)),
            MarkdownFormat::Quote => glyph
                .font_weight(FontWeight::BOLD)
                .text_size(theme.sz(18.0))
                .text_color(theme.mute)
                .child("\u{201c}"),
            MarkdownFormat::Link => glyph.text_size(theme.sz(13.0)).child("Link"),
        };
        div()
            .id(SharedString::from(format!("fmt-{format:?}")))
            .min_w(theme.target(32.0))
            .h(theme.target(32.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover))
            .active(|s| s.bg(theme.pressed))
            .tooltip(fl_tooltip(
                format.label(),
                format.hint().map(SharedString::from),
                theme,
            ))
            // Keep the caret and selection where they are: a press here must not
            // reach anything that would move focus.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| this.apply_compose_format(format, cx)))
            .child(glyph)
    }

    /// The message itself: the live Markdown editor, centered at a readable
    /// width, scrolling on its own below the envelope.
    fn render_compose_body(
        &self,
        theme: &FilamentTheme,
        gutter: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused = self.active_input == ActiveInput::ComposeBody;
        let has_error = self
            .compose_error
            .as_ref()
            .is_some_and(|e| e.field == Some(ComposeField::Body));
        let weak = cx.entity().downgrade();
        let on_toggle_task = move |line_idx: usize, _: &mut Window, cx: &mut gpui::App| {
            let _ = weak.update(cx, |this, cx| {
                if this.compose_body.toggle_task_at_line(line_idx) {
                    this.after_input_edit(ActiveInput::ComposeBody, cx);
                }
            });
        };
        let lines = self.compose_body.render_lines(
            theme,
            RenderOptions {
                focused,
                spell: self.spell.as_ref(),
                markdown: self.compose_rich_html,
                placeholder: if self.compose_rich_html {
                    "Write your message. Markdown is formatted as you type."
                } else {
                    "Write your message."
                },
                overscroll: px(48.0),
                ..RenderOptions::default()
            },
            on_toggle_task,
            |_, _| {},
        );
        let drag_cursor = self.compose_body.drag_cursor();
        let body = div()
            .id("compose-body")
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.compose_body_press(ev, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| this.compose_body_middle(ev, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| this.compose_body_menu(ev, cx)),
            )
            // A row, so the text column's width is settled before its height is
            // measured (see Filament Edit's editor pane).
            .flex()
            .flex_row()
            .justify_center()
            .items_start()
            .px(gutter)
            .pt(px(18.0))
            .child(
                div()
                    .w_full()
                    .max_w(theme.sp(BODY_MAX_W))
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .child(lines),
            );
        div()
            .relative()
            .flex_1()
            .min_h(theme.sp(if self.mobile_layout { 48.0 } else { 120.0 }))
            .overflow_hidden()
            .flex()
            .flex_col()
            .when(has_error, |d| d.border_t_2().border_color(theme.danger))
            .child(
                fl_yscroll_overlay(&self.compose_body.scroll, theme, "compose-body-sb", body)
                    .flex_1(),
            )
            .when_some(drag_cursor, |d, style| {
                d.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, window, _| window.set_window_cursor_style(style),
                    )
                    .absolute()
                    .size_0(),
                )
            })
    }

    /// The attached files, each removable.
    fn render_compose_attachments(
        &self,
        theme: &FilamentTheme,
        gutter: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex_shrink_0()
            .px(gutter)
            .py(px(10.0))
            .border_t_1()
            .border_color(theme.line.opacity(0.45))
            .child(self.render_outgoing_attachments(
                "comp-att",
                &self.compose_attachments,
                true,
                theme,
                cx,
            ))
    }

    /// Attach and Save draft on the left, Send on the right; or the "Discard
    /// this message?" question.
    fn render_compose_footer(
        &self,
        theme: &FilamentTheme,
        gutter: Pixels,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let footer = div()
            .flex_shrink_0()
            .px(gutter)
            .py(px(10.0))
            .border_t_1()
            .border_color(theme.line.opacity(0.45))
            .bg(theme.surf)
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0));
        if self.compose_discard_prompt {
            return footer
                .child(
                    div()
                        .text_color(theme.ink)
                        .text_size(theme.sz(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child("Discard this message?"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            fl_button(
                                "btn-compose-keep",
                                "Keep editing",
                                None,
                                ButtonVariant::Secondary,
                                theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.compose_discard_prompt = false;
                                cx.notify();
                            })),
                        )
                        .child(
                            fl_button(
                                "btn-compose-save-instead",
                                "Save draft",
                                None,
                                ButtonVariant::Secondary,
                                theme,
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.save_and_close_compose(cx)),
                            ),
                        )
                        .child(
                            fl_button(
                                "btn-compose-discard",
                                "Discard",
                                None,
                                ButtonVariant::Danger,
                                theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.discard_compose(cx))),
                        ),
                );
        }

        let attach: AnyElement = if mobile {
            fl_icon_button(
                "btn-compose-attach",
                Icon::Paperclip,
                "Attach files",
                None,
                ButtonVariant::Ghost,
                None,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| this.pick_compose_attachments(cx)))
            .into_any_element()
        } else {
            fl_button_with_icon(
                "btn-compose-attach",
                Icon::Paperclip,
                "Attach",
                None,
                ButtonVariant::Ghost,
                theme,
            )
            .tooltip(fl_tooltip(
                "Attach files (or drop them on the message)",
                None,
                theme,
            ))
            .on_click(cx.listener(|this, _, _, cx| this.pick_compose_attachments(cx)))
            .into_any_element()
        };
        let words = self.compose_body.stats.words;
        let status = if self.compose_saved.is_some()
            && self.compose_saved == Some(self.compose_fingerprint())
        {
            "Draft saved".to_string()
        } else if words > 0 {
            format!("{words} word{}", if words == 1 { "" } else { "s" })
        } else {
            String::new()
        };
        footer
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(attach)
                    .child(
                        fl_button(
                            "btn-compose-draft",
                            if mobile { "Draft" } else { "Save draft" },
                            None,
                            ButtonVariant::Ghost,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.save_compose_draft(cx))),
                    )
                    .when(!mobile && !status.is_empty(), |row| {
                        row.child(
                            div()
                                .ml(px(6.0))
                                .text_color(theme.mute)
                                .text_size(theme.sz(12.5))
                                .child(status),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .when(!mobile, |row| row.child(self.render_send_later_button(theme, cx)))
                    .when(!mobile, |row| {
                        row.child(
                            div()
                                .text_color(theme.mute)
                                .text_size(theme.sz(12.0))
                                .child("Ctrl+Enter"),
                        )
                    })
                    .child(
                        fl_button_with_icon(
                            "btn-compose-send",
                            Icon::Send,
                            "Send",
                            None,
                            ButtonVariant::Signal,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.send_compose(cx))),
                    ),
            )
    }
}

/// The row an envelope field sits in: its label, then the field.
fn envelope_frame(
    label: &'static str,
    active: bool,
    error: bool,
    min_h: Pixels,
    theme: &FilamentTheme,
    gutter: Pixels,
) -> Div {
    div()
        .min_h(min_h)
        .px(gutter)
        .flex()
        .flex_row()
        .items_center()
        .border_b_1()
        .border_color(if active {
            theme.sig.opacity(0.7)
        } else if error {
            theme.danger
        } else {
            theme.line.opacity(0.45)
        })
        .child(
            div()
                .w(px(LABEL_W))
                .flex_shrink_0()
                .text_size(theme.sz(13.0))
                .text_color(if active {
                    theme.sig
                } else if error {
                    theme.danger
                } else {
                    theme.mute
                })
                .child(label),
        )
}

/// A list marker beside three short lines, for the list buttons.
fn list_glyph(marker: &'static str, theme: &FilamentTheme) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.0))
        .child(
            div()
                .text_size(theme.sz(11.0))
                .font_weight(FontWeight::BOLD)
                .child(marker),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .children((0..2).map(|_| div().w(px(9.0)).h(px(1.5)).bg(theme.ink))),
        )
}

fn log_spell_unavailable(err: &str) {
    eprintln!("filament-mail: spell check unavailable: {err}");
}
