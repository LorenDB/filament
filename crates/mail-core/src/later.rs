//! Times to come back to something: when to send a message later or when a
//! snoozed conversation returns, worked out in the user's time zone.
//!
//! "Later today" is three hours from now, rounded to the hour; the mornings are
//! 08:00 local time. Days are counted on the calendar, so a daylight-saving change
//! overnight still lands on 08:00. Every choice is strictly in the future: on a
//! Monday at 09:00, "Monday morning" is next week's.

use crate::when::{self, TimeStyle};
use jiff::civil::{Date, Weekday};
use jiff::{SignedDuration, Timestamp, Zoned};

/// The hour the mornings start.
pub const MORNING_HOUR: i8 = 8;

/// One of the ready-made times a menu offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaterChoice {
    /// Three hours from now, rounded to the hour; only while that is still today.
    LaterToday,
    /// 08:00 tomorrow.
    TomorrowMorning,
    /// 08:00 on the next Monday (today, if it is Monday before 08:00).
    MondayMorning,
    /// 08:00 on Saturday, while the weekend is still ahead.
    ThisWeekend,
    /// 08:00 on Monday of next week.
    NextWeek,
}

impl LaterChoice {
    /// What Send later offers, in order.
    pub const SEND_LATER: [Self; 3] =
        [Self::LaterToday, Self::TomorrowMorning, Self::MondayMorning];
    /// What Snooze offers, in order.
    pub const SNOOZE: [Self; 4] = [
        Self::LaterToday,
        Self::TomorrowMorning,
        Self::ThisWeekend,
        Self::NextWeek,
    ];

    /// The menu's words for it. Snooze says "Tomorrow": a conversation comes back
    /// in the morning either way.
    pub fn label(self, snooze: bool) -> &'static str {
        match self {
            Self::LaterToday => "Later today",
            Self::TomorrowMorning if snooze => "Tomorrow",
            Self::TomorrowMorning => "Tomorrow morning",
            Self::MondayMorning => "Monday morning",
            Self::ThisWeekend => "This weekend",
            Self::NextWeek => "Next week",
        }
    }

    /// The time this choice stands for, seen from `now` in `now`'s time zone, or
    /// `None` when it does not apply now (later today late in the evening, this
    /// weekend once it has begun).
    pub fn at(self, now: &Zoned) -> Option<Zoned> {
        let today = now.date();
        let at = match self {
            Self::LaterToday => {
                let ahead = now
                    .timestamp()
                    .checked_add(SignedDuration::from_hours(3))
                    .ok()?
                    .to_zoned(now.time_zone().clone());
                let hour = ahead.date().at(ahead.hour(), 0, 0, 0);
                let rounded = if ahead.minute() >= 30 {
                    hour.checked_add(SignedDuration::from_hours(1)).ok()?
                } else {
                    hour
                };
                let at = rounded.to_zoned(now.time_zone().clone()).ok()?;
                if at.date() != today {
                    return None;
                }
                at
            }
            Self::TomorrowMorning => morning(today.tomorrow().ok()?, now)?,
            Self::MondayMorning => {
                let at = morning(today, now)?;
                if today.weekday() == Weekday::Monday && at > *now {
                    at
                } else {
                    morning(today.nth_weekday(1, Weekday::Monday).ok()?, now)?
                }
            }
            Self::ThisWeekend => match today.weekday() {
                Weekday::Saturday => {
                    let at = morning(today, now)?;
                    if at <= *now {
                        return None;
                    }
                    at
                }
                Weekday::Sunday => return None,
                _ => morning(today.nth_weekday(1, Weekday::Saturday).ok()?, now)?,
            },
            Self::NextWeek => morning(today.nth_weekday(1, Weekday::Monday).ok()?, now)?,
        };
        (at > *now).then_some(at)
    }
}

/// 08:00 on `date` in `now`'s time zone.
fn morning(date: Date, now: &Zoned) -> Option<Zoned> {
    date.at(MORNING_HOUR, 0, 0, 0)
        .to_zoned(now.time_zone().clone())
        .ok()
}

/// A compact label for a time to come, for a menu's hint and an Outbox or
/// Snoozed row: "17:00" today, "Tomorrow 08:00", "Tue 08:00" within the week,
/// "Dec 14 08:00" this year, else "2027-01-04 08:00".
pub fn short_label(epoch: i64, now: &Zoned, style: TimeStyle) -> String {
    let Ok(at) = Timestamp::from_second(epoch) else {
        return String::new();
    };
    let at = at.to_zoned(now.time_zone().clone());
    let time = when::clock(&at, style.twelve_hour);
    let days = now
        .date()
        .until(at.date())
        .map(|span| span.get_days())
        .unwrap_or(i32::MAX);
    match days {
        0 => time,
        1 => format!("Tomorrow {time}"),
        2..=6 => format!("{} {time}", at.strftime("%a")),
        _ if at.year() == now.year() => {
            if style.day_first {
                format!("{} {} {time}", at.day(), at.strftime("%b"))
            } else {
                format!("{} {} {time}", at.strftime("%b"), at.day())
            }
        }
        _ => format!("{} {time}", at.strftime("%Y-%m-%d")),
    }
}

/// [`short_label`] to follow a word in a sentence: "Scheduled for today 17:00",
/// "Snoozed until tomorrow 08:00", "… until Tue 08:00".
pub fn phrase_label(epoch: i64, now: &Zoned, style: TimeStyle) -> String {
    let label = short_label(epoch, now, style);
    match label.strip_prefix("Tomorrow ") {
        Some(rest) => format!("tomorrow {rest}"),
        None if label.chars().next().is_some_and(|c| c.is_ascii_digit())
            && !label.contains('-') =>
        {
            format!("today {label}")
        }
        None => label,
    }
}

/// The date and time a "Pick date & time" dialog holds, stepped with the arrow
/// keys or its buttons. Minutes stay on a quarter hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickedTime {
    pub date: Date,
    /// Minutes after midnight, 0..1440.
    pub minutes: i32,
}

/// The step of the time buttons.
pub const PICK_STEP_MINUTES: i32 = 15;

impl PickedTime {
    /// Where the dialog starts: tomorrow at 08:00.
    pub fn initial(now: &Zoned) -> Self {
        Self {
            date: now.date().tomorrow().unwrap_or(now.date()),
            minutes: i32::from(MORNING_HOUR) * 60,
        }
    }

    /// The same choice as a ready-made time, so the dialog can open on it.
    pub fn from_zoned(at: &Zoned) -> Self {
        let minutes = i32::from(at.hour()) * 60 + i32::from(at.minute());
        Self {
            date: at.date(),
            minutes: minutes - minutes % PICK_STEP_MINUTES,
        }
    }

    pub fn hour(self) -> i8 {
        (self.minutes / 60) as i8
    }

    pub fn minute(self) -> i8 {
        (self.minutes % 60) as i8
    }

    /// Moves the day by `days`, never before `today`.
    pub fn step_days(&mut self, days: i32, today: Date) {
        if let Ok(date) = self.date.checked_add(jiff::Span::new().days(days)) {
            self.date = date.max(today);
        }
    }

    /// Moves the time by `minutes` within the day (wrapping past midnight moves
    /// the day too).
    pub fn step_minutes(&mut self, minutes: i32, today: Date) {
        let total = self.minutes + minutes;
        let days = total.div_euclid(24 * 60);
        self.minutes = total.rem_euclid(24 * 60);
        if days != 0 {
            self.step_days(days, today);
        }
    }

    /// The moment in `now`'s time zone. A time a daylight-saving change skips
    /// moves forward with it.
    pub fn to_zoned(self, now: &Zoned) -> Option<Zoned> {
        self.date
            .at(self.hour(), self.minute(), 0, 0)
            .to_zoned(now.time_zone().clone())
            .ok()
    }

    /// Unix seconds, when the picked moment is still at least a minute ahead.
    pub fn future_epoch(self, now: &Zoned) -> Option<i64> {
        let at = self.to_zoned(now)?;
        let epoch = at.timestamp().as_second();
        (epoch >= now.timestamp().as_second() + 60).then_some(epoch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZone;

    fn ny() -> TimeZone {
        TimeZone::get("America/New_York").expect("the tz database has New York")
    }

    fn at(tz: &TimeZone, y: i16, mo: i8, d: i8, h: i8, mi: i8) -> Zoned {
        jiff::civil::date(y, mo, d)
            .at(h, mi, 0, 0)
            .to_zoned(tz.clone())
            .unwrap()
    }

    fn hm(z: &Zoned) -> (i16, i8, i8, i8, i8) {
        (z.year(), z.month(), z.day(), z.hour(), z.minute())
    }

    const H24: TimeStyle = TimeStyle {
        twelve_hour: false,
        day_first: false,
    };

    #[test]
    fn later_today_is_three_hours_on_rounded_to_the_hour() {
        let tz = ny();
        // Thursday 3 December 2026.
        let now = at(&tz, 2026, 12, 3, 13, 20);
        assert_eq!(
            hm(&LaterChoice::LaterToday.at(&now).unwrap()),
            (2026, 12, 3, 16, 0)
        );
        let now = at(&tz, 2026, 12, 3, 13, 40);
        assert_eq!(
            hm(&LaterChoice::LaterToday.at(&now).unwrap()),
            (2026, 12, 3, 17, 0)
        );
        // Not offered once three hours on is tomorrow.
        assert_eq!(
            LaterChoice::LaterToday.at(&at(&tz, 2026, 12, 3, 21, 0)),
            None
        );
        assert_eq!(
            LaterChoice::LaterToday.at(&at(&tz, 2026, 12, 3, 20, 31)),
            None
        );
        assert!(
            LaterChoice::LaterToday
                .at(&at(&tz, 2026, 12, 3, 20, 0))
                .is_some()
        );
    }

    #[test]
    fn later_today_counts_real_hours_across_a_clock_change() {
        let tz = ny();
        // Clocks go forward at 02:00 on 8 March 2026: 00:30 EST plus three hours is
        // 04:30 EDT.
        let now = at(&tz, 2026, 3, 8, 0, 30);
        let later = LaterChoice::LaterToday.at(&now).unwrap();
        assert_eq!(hm(&later), (2026, 3, 8, 5, 0));
        assert_eq!(later.offset().seconds(), -4 * 3600);
        // And back at 02:00 on 1 November 2026: 00:20 EDT plus three hours is 02:20 EST.
        let now = at(&tz, 2026, 11, 1, 0, 20);
        assert_eq!(
            hm(&LaterChoice::LaterToday.at(&now).unwrap()),
            (2026, 11, 1, 2, 0)
        );
    }

    #[test]
    fn mornings_are_eight_local_time_even_after_a_clock_change() {
        let tz = ny();
        let now = at(&tz, 2026, 3, 7, 21, 0);
        let tomorrow = LaterChoice::TomorrowMorning.at(&now).unwrap();
        assert_eq!(hm(&tomorrow), (2026, 3, 8, 8, 0));
        assert_eq!(tomorrow.offset().seconds(), -4 * 3600);
        // Ten real hours later, not eleven.
        assert_eq!(
            tomorrow.timestamp().as_second() - now.timestamp().as_second(),
            10 * 3600
        );
        // Just after midnight, "tomorrow" is still the next calendar day.
        let now = at(&tz, 2026, 12, 3, 0, 10);
        assert_eq!(
            hm(&LaterChoice::TomorrowMorning.at(&now).unwrap()),
            (2026, 12, 4, 8, 0)
        );
    }

    #[test]
    fn monday_morning_is_always_ahead() {
        let tz = ny();
        // Thursday → next Monday.
        let now = at(&tz, 2026, 12, 3, 15, 0);
        assert_eq!(
            hm(&LaterChoice::MondayMorning.at(&now).unwrap()),
            (2026, 12, 7, 8, 0)
        );
        // Sunday evening → tomorrow.
        let now = at(&tz, 2026, 12, 6, 22, 0);
        assert_eq!(
            hm(&LaterChoice::MondayMorning.at(&now).unwrap()),
            (2026, 12, 7, 8, 0)
        );
        // Monday before eight → today.
        let now = at(&tz, 2026, 12, 7, 7, 30);
        assert_eq!(
            hm(&LaterChoice::MondayMorning.at(&now).unwrap()),
            (2026, 12, 7, 8, 0)
        );
        // Already Monday 09:00 → next week's Monday.
        let now = at(&tz, 2026, 12, 7, 9, 0);
        assert_eq!(
            hm(&LaterChoice::MondayMorning.at(&now).unwrap()),
            (2026, 12, 14, 8, 0)
        );
        // Exactly 08:00 is not ahead either.
        let now = at(&tz, 2026, 12, 7, 8, 0);
        assert_eq!(
            hm(&LaterChoice::MondayMorning.at(&now).unwrap()),
            (2026, 12, 14, 8, 0)
        );
    }

    #[test]
    fn this_weekend_is_saturday_while_it_is_still_ahead() {
        let tz = ny();
        let now = at(&tz, 2026, 12, 3, 15, 0);
        assert_eq!(
            hm(&LaterChoice::ThisWeekend.at(&now).unwrap()),
            (2026, 12, 5, 8, 0)
        );
        // Friday night.
        let now = at(&tz, 2026, 12, 4, 23, 0);
        assert_eq!(
            hm(&LaterChoice::ThisWeekend.at(&now).unwrap()),
            (2026, 12, 5, 8, 0)
        );
        // Early Saturday: this morning.
        let now = at(&tz, 2026, 12, 5, 6, 0);
        assert_eq!(
            hm(&LaterChoice::ThisWeekend.at(&now).unwrap()),
            (2026, 12, 5, 8, 0)
        );
        // The weekend has begun: not offered.
        assert_eq!(
            LaterChoice::ThisWeekend.at(&at(&tz, 2026, 12, 5, 9, 0)),
            None
        );
        assert_eq!(
            LaterChoice::ThisWeekend.at(&at(&tz, 2026, 12, 6, 9, 0)),
            None
        );
    }

    #[test]
    fn next_week_is_the_monday_after_this_week() {
        let tz = ny();
        let now = at(&tz, 2026, 12, 3, 15, 0);
        assert_eq!(
            hm(&LaterChoice::NextWeek.at(&now).unwrap()),
            (2026, 12, 7, 8, 0)
        );
        // On Sunday, next week starts tomorrow.
        let now = at(&tz, 2026, 12, 6, 10, 0);
        assert_eq!(
            hm(&LaterChoice::NextWeek.at(&now).unwrap()),
            (2026, 12, 7, 8, 0)
        );
        // On Monday morning, it is a week away, even before eight.
        let now = at(&tz, 2026, 12, 7, 7, 0);
        assert_eq!(
            hm(&LaterChoice::NextWeek.at(&now).unwrap()),
            (2026, 12, 14, 8, 0)
        );
    }

    #[test]
    fn labels_say_how_far_away_it_is() {
        let tz = ny();
        let now = at(&tz, 2026, 12, 3, 13, 0);
        let epoch = |d: i8, h: i8| at(&tz, 2026, 12, d, h, 0).timestamp().as_second();
        assert_eq!(short_label(epoch(3, 17), &now, H24), "17:00");
        assert_eq!(short_label(epoch(4, 8), &now, H24), "Tomorrow 08:00");
        assert_eq!(short_label(epoch(8, 8), &now, H24), "Tue 08:00");
        assert_eq!(short_label(epoch(14, 8), &now, H24), "Dec 14 08:00");
        let eu = TimeStyle {
            twelve_hour: false,
            day_first: true,
        };
        assert_eq!(short_label(epoch(14, 8), &now, eu), "14 Dec 08:00");
        let next_year = at(&tz, 2027, 1, 4, 8, 0).timestamp().as_second();
        assert_eq!(short_label(next_year, &now, H24), "2027-01-04 08:00");
        let us = TimeStyle {
            twelve_hour: true,
            day_first: false,
        };
        assert_eq!(short_label(epoch(4, 8), &now, us), "Tomorrow 8:00 AM");

        assert_eq!(phrase_label(epoch(3, 17), &now, H24), "today 17:00");
        assert_eq!(phrase_label(epoch(4, 8), &now, H24), "tomorrow 08:00");
        assert_eq!(phrase_label(epoch(8, 8), &now, H24), "Tue 08:00");
        assert_eq!(phrase_label(next_year, &now, H24), "2027-01-04 08:00");
    }

    #[test]
    fn the_picker_steps_and_only_accepts_the_future() {
        let tz = ny();
        let now = at(&tz, 2026, 12, 3, 13, 0);
        let today = now.date();
        let mut pick = PickedTime::initial(&now);
        assert_eq!(
            (pick.date, pick.hour(), pick.minute()),
            (jiff::civil::date(2026, 12, 4), 8, 0)
        );
        pick.step_minutes(-PICK_STEP_MINUTES, today);
        assert_eq!((pick.hour(), pick.minute()), (7, 45));
        pick.step_days(-5, today);
        assert_eq!(pick.date, today, "never before today");
        // 07:45 today has passed.
        assert_eq!(pick.future_epoch(&now), None);
        pick.step_minutes(6 * 60, today);
        assert_eq!((pick.hour(), pick.minute()), (13, 45));
        assert!(pick.future_epoch(&now).is_some());
        // Past midnight moves the day.
        pick.step_minutes(11 * 60, today);
        assert_eq!(
            (pick.date, pick.hour(), pick.minute()),
            (jiff::civil::date(2026, 12, 4), 0, 45)
        );
        pick.step_minutes(-60, today);
        assert_eq!((pick.date, pick.hour(), pick.minute()), (today, 23, 45));
        // The same moment as a ready-made choice.
        let monday = LaterChoice::MondayMorning.at(&now).unwrap();
        let from = PickedTime::from_zoned(&monday);
        assert_eq!(
            from.future_epoch(&now),
            Some(monday.timestamp().as_second())
        );
    }
}
