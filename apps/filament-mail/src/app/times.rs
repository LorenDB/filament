//! Times in the lists and the reader: worked out from each message's epoch when
//! it is drawn, in the user's clock and date order, so they never go stale.
//!
//! A row shows "18:42" today, "Yesterday" tomorrow and a weekday later without a
//! reload. Only the rows on screen are formatted, once per frame. A slow ticker
//! asks for a redraw when the local date changes (midnight, or the computer waking
//! from a long sleep), which is the only time a label can change by itself.

use super::*;
use jiff::{Zoned, civil::Date};
use mail_core::Thread;
use mail_core::when::{self, ClockSetting, TimeStyle};

/// How often to look at the date. A redraw happens only when it has changed.
const DATE_CHECK_EVERY: Duration = Duration::from_secs(30);

/// What the app knows about how to write times.
#[derive(Debug)]
pub(super) struct Times {
    /// The desktop's clock preference, once the settings portal has answered.
    desktop_twelve_hour: Option<bool>,
    /// `LC_ALL`, `LC_TIME` or `LANG`, as the app started.
    locale: Option<String>,
    /// The date the last check saw.
    today: Option<Date>,
    upkeep_started: bool,
}

impl Default for Times {
    fn default() -> Self {
        let var = |name: &str| std::env::var(name).ok();
        let (all, time, lang) = (var("LC_ALL"), var("LC_TIME"), var("LANG"));
        Self {
            desktop_twelve_hour: None,
            locale: when::time_locale(all.as_deref(), time.as_deref(), lang.as_deref())
                .map(str::to_string),
            today: None,
            upkeep_started: false,
        }
    }
}

/// Everything needed to label times for one frame: the clock now, and the style.
pub(super) struct TimeCtx {
    now: Zoned,
    style: TimeStyle,
}

impl TimeCtx {
    /// The compact label for a conversation row: its latest message's time. Rows
    /// with no real date (sample mail, a message just sent) keep their own text.
    pub(super) fn thread(&self, thread: &Thread) -> String {
        match thread.messages.last() {
            Some(latest) if when::is_real_time(latest.sort_epoch) => {
                when::list_label(latest.sort_epoch, &self.now, self.style)
            }
            _ => thread.last_timestamp.clone(),
        }
    }

    /// A message's time for its header, with the time of day.
    pub(super) fn message(&self, msg: &Message) -> String {
        if when::is_real_time(msg.sort_epoch) {
            when::message_label(msg.sort_epoch, &self.now, self.style)
        } else {
            msg.timestamp.clone()
        }
    }

    pub(super) fn now(&self) -> &Zoned {
        &self.now
    }

    /// "25 Nov" rather than "Nov 25".
    pub(super) fn day_first(&self) -> bool {
        self.style.day_first
    }

    /// The time of day of `at`: "14:05" or "2:05 PM".
    pub(super) fn clock(&self, at: &Zoned) -> String {
        when::clock(at, self.style.twelve_hour)
    }

    /// When a scheduled message goes or a snoozed conversation comes back: "Tue 08:00".
    pub(super) fn later(&self, epoch: i64) -> String {
        mail_core::later::short_label(epoch, &self.now, self.style)
    }

    /// The same after a word in a sentence: "until tomorrow 08:00".
    pub(super) fn later_phrase(&self, epoch: i64) -> String {
        mail_core::later::phrase_label(epoch, &self.now, self.style)
    }

    /// The unabbreviated date, for the expanded header and the tooltip. Empty for
    /// a message without a real date.
    pub(super) fn full(&self, msg: &Message) -> String {
        if when::is_real_time(msg.sort_epoch) {
            when::full_date(msg.sort_epoch, &self.now, self.style)
        } else {
            String::new()
        }
    }

    /// How this frame writes times.
    pub(super) fn style(&self) -> TimeStyle {
        self.style
    }
}

impl MailApp {
    /// The clock and style for this frame.
    pub(super) fn time_ctx(&self) -> TimeCtx {
        TimeCtx {
            now: Zoned::now(),
            style: TimeStyle::resolve(
                self.config.clock,
                self.times.desktop_twelve_hour,
                self.times.locale.as_deref(),
            ),
        }
    }

    /// The Clock setting's buttons: System, 24-hour, 12-hour.
    pub(super) fn render_clock_setting(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut buttons = div().flex().flex_row().gap(px(6.0));
        for setting in ClockSetting::ALL {
            let active = self.config.clock == setting;
            buttons = buttons.child(
                fl_button(
                    SharedString::from(format!("set-clock-{}", setting.label())),
                    setting.label(),
                    None,
                    if active {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    theme,
                )
                .h(theme.target(32.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.config.clock = setting;
                    let _ = this.config.save();
                    cx.notify();
                })),
            );
        }
        buttons.into_any_element()
    }

    /// Starts redrawing when the date changes and asks the desktop for its clock
    /// preference. Once per run, however many windows come and go.
    pub(super) fn start_time_upkeep(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.times.upkeep_started, true) {
            return;
        }
        self.times.today = Some(Zoned::now().date());
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DATE_CHECK_EVERY).await;
                let today = Zoned::now().date();
                let alive = this.update(cx, |app, cx| {
                    if app.times.today != Some(today) {
                        app.times.today = Some(today);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        #[cfg(target_os = "linux")]
        {
            let job = crate::background::run_blocking("clock-format", desktop_clock_is_twelve_hour);
            cx.spawn(async move |this, cx| {
                if let Ok(Some(twelve)) = job.await {
                    let _ = this.update(cx, |app, cx| {
                        app.times.desktop_twelve_hour = Some(twelve);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }
}

/// Whether the desktop is set to a 12-hour clock, asked of the settings portal
/// (GNOME's `clock-format` is shared there; KDE follows the locale, which the
/// environment already says). `None` if there is no answer.
#[cfg(target_os = "linux")]
fn desktop_clock_is_twelve_hour() -> Option<bool> {
    use ashpd::desktop::settings::Settings;
    let format = futures::executor::block_on(async {
        let settings = Settings::new().await.ok()?;
        settings
            .read::<String>("org.gnome.desktop.interface", "clock-format")
            .await
            .ok()
    })?;
    parse_clock_format(&format)
}

/// GNOME's `clock-format` is "12h" or "24h".
#[cfg(any(target_os = "linux", test))]
fn parse_clock_format(value: &str) -> Option<bool> {
    match value.trim() {
        "12h" => Some(true),
        "24h" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::{TimeZone, offset};

    fn ctx(now: Zoned, style: TimeStyle) -> TimeCtx {
        TimeCtx { now, style }
    }

    fn at(day: i8, h: i8) -> Zoned {
        jiff::civil::date(2026, 11, day)
            .at(h, 0, 0, 0)
            .to_zoned(TimeZone::fixed(offset(-5)))
            .unwrap()
    }

    fn message(epoch: i64, stored: &str) -> Message {
        Message {
            sort_epoch: epoch,
            timestamp: stored.into(),
            ..Default::default()
        }
    }

    #[test]
    fn labels_follow_the_clock_not_the_stored_text() {
        let sent = at(26, 18).timestamp().as_second();
        let thread = Thread {
            last_timestamp: "stale".into(),
            messages: vec![message(sent, "stale")],
            ..Default::default()
        };
        let h24 = TimeStyle {
            twelve_hour: false,
            day_first: false,
        };
        let h12 = TimeStyle {
            twelve_hour: true,
            day_first: false,
        };
        assert_eq!(ctx(at(26, 20), h24).thread(&thread), "18:00");
        assert_eq!(ctx(at(26, 20), h12).thread(&thread), "6:00 PM");
        assert_eq!(ctx(at(27, 8), h24).thread(&thread), "Yesterday");
        assert_eq!(ctx(at(26, 20), h12).message(&thread.messages[0]), "6:00 PM");
        assert!(
            ctx(at(26, 20), h12)
                .full(&thread.messages[0])
                .ends_with("at 6:00 PM")
        );
    }

    #[test]
    fn messages_without_a_date_keep_their_text() {
        let style = TimeStyle::default();
        let thread = Thread {
            last_timestamp: "Yesterday".into(),
            messages: vec![message(14, "Nov 23 19:50")],
            ..Default::default()
        };
        let ctx = ctx(at(26, 20), style);
        assert_eq!(ctx.thread(&thread), "Yesterday");
        assert_eq!(ctx.message(&thread.messages[0]), "Nov 23 19:50");
        assert_eq!(ctx.full(&thread.messages[0]), "");
        // A thread with no messages shows its own label.
        let empty = Thread {
            last_timestamp: "now".into(),
            ..Default::default()
        };
        assert_eq!(ctx.thread(&empty), "now");
    }

    #[test]
    fn gnome_clock_formats() {
        assert_eq!(parse_clock_format("12h"), Some(true));
        assert_eq!(parse_clock_format("24h\n"), Some(false));
        assert_eq!(parse_clock_format(""), None);
        assert_eq!(parse_clock_format("auto"), None);
    }
}
