//! Send later and Snooze: the menus of ready-made times (`mail_core::later`), the
//! "Pick date & time" dialog both share, and the timer that sends scheduled mail
//! and wakes snoozed conversations while the app runs.
//!
//! The dialog steps a day and a time with buttons big enough for a finger, or with
//! the keys: Left and Right move the day (Shift: a week), Up and Down the time by a
//! quarter hour (Shift: an hour), Enter confirms and Escape closes.

use super::context_menu::ContextAction;
use super::*;
use jiff::Zoned;
use mail_core::later::{LaterChoice, PICK_STEP_MINUTES, PickedTime};

/// How long the timer sleeps at most between looks at the Outbox and the snoozed
/// conversations. A computer's sleep stops the clock the timer runs on, so the
/// look after waking comes at most this long after; waking also looks at once.
const TICK_AT_MOST: Duration = Duration::from_secs(30);
/// How soon the timer looks again when something was due and is still waiting.
const OVERDUE_RETRY_SECS: i64 = 5;

/// What a time is being picked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LaterFor {
    /// The message in the composer.
    Send,
    /// These conversations.
    Snooze(Vec<String>),
}

/// The "Pick date & time" dialog.
#[derive(Debug, Clone)]
pub(super) struct TimePicker {
    purpose: LaterFor,
    picked: PickedTime,
    /// Why the picked time can't be used (it has passed).
    error: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct LaterState {
    /// Where the menu was that a submenu (Snooze…, Send later…) opens in place of.
    pub(super) menu_at: Point<Pixels>,
    pub(super) picker: Option<TimePicker>,
    /// The reader's Snooze button and the composer's Send later button, so their
    /// menus open under them from the keyboard too.
    pub(super) snooze_button: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) send_later_button: Rc<Cell<Option<Bounds<Pixels>>>>,
    ticker_started: bool,
}

/// Unix seconds now.
pub(super) fn now_epoch() -> i64 {
    jiff::Timestamp::now().as_second()
}

impl MailApp {
    /// The ready-made times a menu offers now, each with its label and when it is.
    pub(super) fn later_choices(&self, snooze: bool) -> Vec<(&'static str, String, LaterChoice)> {
        let times = self.time_ctx();
        let now = times.now().clone();
        let choices: &[LaterChoice] = if snooze {
            &LaterChoice::SNOOZE
        } else {
            &LaterChoice::SEND_LATER
        };
        choices
            .iter()
            .filter_map(|&choice| {
                let at = choice.at(&now)?;
                Some((
                    choice.label(snooze),
                    times.later(at.timestamp().as_second()),
                    choice,
                ))
            })
            .collect()
    }

    /// The conversations a Snooze from `target`'s menu acts on: the chosen ones
    /// when the menu is on one of them, else the one it is on (or the open one).
    pub(super) fn snooze_ids_for(&self, target: &ContextTarget) -> Vec<String> {
        let id = match target {
            ContextTarget::Thread(id) => Some(id.clone()),
            ContextTarget::Snooze(ids) => return ids.clone(),
            _ => self.selected_thread_id.clone(),
        };
        match id {
            Some(id) if self.multi_selected.len() > 1 && self.multi_selected.contains(&id) => {
                self.multi_selected.clone()
            }
            Some(id) => vec![id],
            None => Vec::new(),
        }
    }

    /// Runs a Send later or Snooze menu item.
    pub(super) fn run_later_action(
        &mut self,
        action: ContextAction,
        target: ContextTarget,
        cx: &mut Context<Self>,
    ) {
        let at = self.later.menu_at;
        match action {
            ContextAction::SnoozeMenu => {
                let ids = self.snooze_ids_for(&target);
                if !ids.is_empty() {
                    self.open_context_menu(at, ContextTarget::Snooze(ids), cx);
                }
            }
            ContextAction::SendLaterMenu => {
                self.open_context_menu(at, ContextTarget::SendLater, cx)
            }
            ContextAction::Later(choice) => {
                let Some(when) = choice.at(&Zoned::now()) else {
                    return;
                };
                let epoch = when.timestamp().as_second();
                match target {
                    ContextTarget::Snooze(ids) => self.snooze_and_advance(ids, epoch, cx),
                    _ => self.send_compose_later(epoch, cx),
                }
            }
            ContextAction::PickLater => {
                let purpose = match target {
                    ContextTarget::Snooze(ids) => LaterFor::Snooze(ids),
                    _ => LaterFor::Send,
                };
                self.open_time_picker(purpose, cx);
            }
            ContextAction::Unsnooze => {
                let ids = self.snooze_ids_for(&target);
                self.unsnooze_threads(&ids, cx);
            }
            _ => {}
        }
    }

    /// Snooze from the keyboard: the menu under the reader's Snooze button, for
    /// the chosen conversations or the open one.
    pub(super) fn open_snooze_menu(&mut self, cx: &mut Context<Self>) {
        let ids = if self.selection_bar_visible() {
            self.multi_selected.clone()
        } else {
            self.selected_thread_id.clone().into_iter().collect()
        };
        if ids.is_empty() || !self.can_snooze(&ids) {
            return;
        }
        let at = match self.later.snooze_button.get() {
            Some(b) if self.selected_thread_id.is_some() => point(b.left(), b.bottom() + px(4.0)),
            _ => point(px(240.0), px(120.0)),
        };
        self.open_context_menu(at, ContextTarget::Snooze(ids), cx);
        if let Some(menu) = self.context_menu.as_mut() {
            menu.highlight_first();
        }
    }

    /// Send later from the keyboard: the menu over the composer's button.
    pub(super) fn open_send_later_menu(&mut self, cx: &mut Context<Self>) {
        if !self.compose_open || self.dialog_open() {
            return;
        }
        let at = match self.later.send_later_button.get() {
            Some(b) => point(b.right(), b.top() - px(4.0)),
            None => point(px(240.0), px(120.0)),
        };
        self.open_context_menu(at, ContextTarget::SendLater, cx);
        if let Some(menu) = self.context_menu.as_mut() {
            menu.highlight_first();
        }
    }

    /// The composer's Send later button, beside Send.
    pub(super) fn render_send_later_button(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = self.later.send_later_button.clone();
        let open = self
            .context_menu
            .as_ref()
            .is_some_and(|m| *m.target() == ContextTarget::SendLater);
        fl_button_with_icon(
            "btn-compose-later",
            Icon::Clock,
            "Send later",
            None,
            ButtonVariant::Secondary,
            theme,
        )
        .when(open, |b| b.bg(theme.selected))
        .when(!open, |b| {
            b.tooltip(fl_tooltip(
                "Send later · choose when it goes out",
                self.hint(Command::SendLater),
                theme,
            ))
        })
        .child(
            canvas(
                move |bounds, _, _| button.set(Some(bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
            let at = match this.later.send_later_button.get() {
                Some(b) => point(b.right(), b.top() - px(4.0)),
                None => ev.position(),
            };
            this.open_context_menu(at, ContextTarget::SendLater, cx);
            if ev.is_keyboard()
                && let Some(menu) = this.context_menu.as_mut()
            {
                menu.highlight_first();
            }
        }))
        .into_any_element()
    }

    // ---- the "Pick date & time" dialog -----------------------------------------------

    fn open_time_picker(&mut self, purpose: LaterFor, cx: &mut Context<Self>) {
        let now = Zoned::now();
        // A conversation snoozed already starts from its time.
        let current = match &purpose {
            LaterFor::Snooze(ids) => ids
                .iter()
                .find_map(|id| self.store.snoozed.get(id))
                .and_then(|&at| jiff::Timestamp::from_second(at).ok())
                .map(|t| t.to_zoned(now.time_zone().clone())),
            LaterFor::Send => None,
        };
        let picked = current.filter(|at| *at > now).map_or_else(
            || PickedTime::initial(&now),
            |at| PickedTime::from_zoned(&at),
        );
        self.later.picker = Some(TimePicker {
            purpose,
            picked,
            error: None,
        });
        self.active_input = ActiveInput::None;
        cx.notify();
    }

    pub(super) fn close_time_picker(&mut self, cx: &mut Context<Self>) -> bool {
        if self.later.picker.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    fn step_picker(&mut self, days: i32, minutes: i32, cx: &mut Context<Self>) {
        let today = Zoned::now().date();
        if let Some(picker) = self.later.picker.as_mut() {
            if days != 0 {
                picker.picked.step_days(days, today);
            }
            if minutes != 0 {
                picker.picked.step_minutes(minutes, today);
            }
            picker.error = None;
            cx.notify();
        }
    }

    fn confirm_time_picker(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.later.picker.as_mut() else {
            return;
        };
        let Some(epoch) = picker.picked.future_epoch(&Zoned::now()) else {
            picker.error = Some("That time has passed. Pick one at least a minute from now.");
            cx.notify();
            return;
        };
        let purpose = picker.purpose.clone();
        self.later.picker = None;
        match purpose {
            LaterFor::Send => self.send_compose_later(epoch, cx),
            LaterFor::Snooze(ids) => self.snooze_and_advance(ids, epoch, cx),
        }
        cx.notify();
    }

    /// Keys while the dialog is open: it takes all of them. Returns whether it was.
    pub(super) fn time_picker_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if self.later.picker.is_none() {
            return false;
        }
        let shift = ks.modifiers.shift;
        match ks.key.as_str() {
            "left" => self.step_picker(if shift { -7 } else { -1 }, 0, cx),
            "right" => self.step_picker(if shift { 7 } else { 1 }, 0, cx),
            "up" => self.step_picker(0, if shift { 60 } else { PICK_STEP_MINUTES }, cx),
            "down" => self.step_picker(0, if shift { -60 } else { -PICK_STEP_MINUTES }, cx),
            "pageup" => self.step_picker(7, 0, cx),
            "pagedown" => self.step_picker(-7, 0, cx),
            "enter" => self.confirm_time_picker(cx),
            "escape" => {
                self.close_time_picker(cx);
            }
            _ => {}
        }
        true
    }

    pub(super) fn render_time_picker(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(picker) = self.later.picker.as_ref() else {
            return div().into_any_element();
        };
        let now = Zoned::now();
        let picked = picker.picked;
        let at = picked.to_zoned(&now);
        let day = at.as_ref().map_or_else(String::new, |at| {
            let days = now
                .date()
                .until(at.date())
                .map(|s| s.get_days())
                .unwrap_or(0);
            let date = if self.time_ctx().day_first() {
                at.strftime("%a %-d %b").to_string()
            } else {
                at.strftime("%a, %b %-d").to_string()
            };
            match days {
                0 => format!("Today · {date}"),
                1 => format!("Tomorrow · {date}"),
                _ => date,
            }
        });
        let clock = at
            .as_ref()
            .map_or_else(String::new, |at| self.time_ctx().clock(at));
        let (title, explain, confirm) = match &picker.purpose {
            LaterFor::Send => (
                "Send later",
                "Filament Mail sends it at that time if it's running; otherwise as soon as it next starts.",
                "Schedule",
            ),
            LaterFor::Snooze(ids) => (
                if ids.len() > 1 {
                    "Snooze conversations"
                } else {
                    "Snooze conversation"
                },
                "It leaves the Inbox until then and comes back unread. Snooze is kept on this computer.",
                "Snooze",
            ),
        };
        let stepper = |id: &'static str,
                       label: &'static str,
                       value: String,
                       back: (i32, i32),
                       fwd: (i32, i32),
                       back_tip: &'static str,
                       fwd_tip: &'static str,
                       cx: &mut Context<Self>| {
            let side = theme.target(32.0);
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(theme.sp(52.0))
                        .flex_shrink_0()
                        .text_color(theme.mute)
                        .text_size(theme.text(filament_ui::TextStep::Ui))
                        .child(label),
                )
                .child(
                    fl_icon_button(
                        SharedString::from(format!("{id}-back")),
                        Icon::ChevronLeft,
                        back_tip,
                        None,
                        ButtonVariant::Secondary,
                        None,
                        theme,
                    )
                    .w(side)
                    .h(side)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.step_picker(back.0, back.1, cx)),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(side)
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .border_1()
                        .border_color(theme.line2)
                        .bg(theme.bg)
                        .text_color(theme.ink)
                        .text_size(theme.text(filament_ui::TextStep::Body))
                        .font_weight(FontWeight::MEDIUM)
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_center()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(value),
                        ),
                )
                .child(
                    fl_icon_button(
                        SharedString::from(format!("{id}-fwd")),
                        Icon::ChevronRight,
                        fwd_tip,
                        None,
                        ButtonVariant::Secondary,
                        None,
                        theme,
                    )
                    .w(side)
                    .h(side)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.step_picker(fwd.0, fwd.1, cx)),
                    ),
                )
        };
        let hour = format!("{:02}", picked.hour());
        let minute = format!("{:02}", picked.minute());
        let keys_line = (!self.mobile_layout).then(|| {
            div()
                .text_color(theme.mute)
                .text_size(theme.text(filament_ui::TextStep::Value))
                .font_family(filament_ui::FONT_MONO)
                .child("←/→ day · ↑/↓ 15 min · Shift: week / hour · Enter")
        });
        fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 440.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(20.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.text(filament_ui::TextStep::Body))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.text(filament_ui::TextStep::Ui))
                            .line_height(theme.text_leading(filament_ui::TextStep::Ui))
                            .child(explain),
                    )
                    .child(stepper(
                        "pick-day",
                        "Day",
                        day,
                        (-1, 0),
                        (1, 0),
                        "Day before",
                        "Day after",
                        cx,
                    ))
                    .child(stepper(
                        "pick-hour",
                        "Hour",
                        hour,
                        (0, -60),
                        (0, 60),
                        "An hour earlier",
                        "An hour later",
                        cx,
                    ))
                    .child(stepper(
                        "pick-minute",
                        "Minute",
                        minute,
                        (0, -PICK_STEP_MINUTES),
                        (0, PICK_STEP_MINUTES),
                        "15 minutes earlier",
                        "15 minutes later",
                        cx,
                    ))
                    .child(
                        div()
                            .text_color(theme.ink)
                            .text_size(theme.text(filament_ui::TextStep::Ui))
                            .child(format!(
                                "{clock} · {}",
                                now.time_zone().iana_name().unwrap_or("local time")
                            )),
                    )
                    .when_some(picker.error, |col, error| {
                        col.child(
                            div()
                                .text_color(theme.danger)
                                .text_size(theme.text(filament_ui::TextStep::Ui))
                                .child(error),
                        )
                    })
                    .children(keys_line),
            )
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(4.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        fl_button(
                            "btn-pick-cancel",
                            "Cancel",
                            None,
                            ButtonVariant::Secondary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_time_picker(cx);
                        })),
                    )
                    .child(
                        fl_button(
                            "btn-pick-confirm",
                            confirm,
                            None,
                            ButtonVariant::Primary,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_time_picker(cx))),
                    ),
            )
            .into_any_element()
    }

    // ---- the timer ------------------------------------------------------------------

    /// Starts the timer that sends scheduled mail and retries, and wakes snoozed
    /// conversations, while the app runs. Once per run.
    pub(super) fn start_later_ticker(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.later.ticker_started, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut wait = Duration::from_secs(1);
            loop {
                cx.background_executor().timer(wait).await;
                let next = this.update(cx, |app, cx| {
                    app.outbox_tick(cx);
                    app.review_snoozes(cx);
                    app.next_later_deadline()
                });
                let Ok(next) = next else {
                    break;
                };
                let most = TICK_AT_MOST.as_secs() as i64;
                wait = Duration::from_secs(match next.map(|at| at - now_epoch()) {
                    None => most,
                    // Still due after a tick: something is in the way; look again soon.
                    Some(until) if until <= 0 => OVERDUE_RETRY_SECS,
                    Some(until) => until.min(most),
                } as u64);
            }
        })
        .detach();
    }

    /// The soonest time something is due: a scheduled or retried message, or a
    /// snoozed conversation's return.
    fn next_later_deadline(&self) -> Option<i64> {
        let outbox = self.outbox_next_due();
        let snooze = self.store.snoozed.values().min().copied();
        outbox.into_iter().chain(snooze).min()
    }
}
