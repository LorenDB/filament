//! Times as the user reads them: relative to today, in their time zone, on a 12-
//! or 24-hour clock, with the day before or after the month.
//!
//! The labels are computed from a message's epoch every time they are drawn (for
//! the rows on screen only), so "18:42" becomes "Yesterday" at midnight without
//! reloading anything. Month and day names stay English because the app is not
//! translated; the clock and the order of day and month follow the desktop's
//! preference or the locale.

use jiff::Zoned;
use serde::{Deserialize, Serialize};

/// The Clock setting: follow the desktop and locale, or force one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClockSetting {
    #[serde(rename = "24h")]
    Hour24,
    #[serde(rename = "12h")]
    Hour12,
    /// The desktop's preference when it can be read, else the locale's. Also what
    /// a value this version does not know reads as (`other` goes last).
    #[default]
    #[serde(rename = "system", other)]
    System,
}

impl ClockSetting {
    pub const ALL: [Self; 3] = [Self::System, Self::Hour24, Self::Hour12];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Hour24 => "24-hour",
            Self::Hour12 => "12-hour",
        }
    }
}

/// How times and dates are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeStyle {
    /// "2:05 PM" rather than "14:05".
    pub twelve_hour: bool,
    /// "25 Nov" rather than "Nov 25".
    pub day_first: bool,
}

impl Default for TimeStyle {
    /// What an unknown locale gets: a 24-hour clock and "Nov 25".
    fn default() -> Self {
        Self {
            twelve_hour: false,
            day_first: false,
        }
    }
}

impl TimeStyle {
    /// The style for `setting`. `desktop_twelve_hour` is the desktop's own clock
    /// preference when it could be read; `locale` is a value like `en_US.UTF-8`.
    pub fn resolve(
        setting: ClockSetting,
        desktop_twelve_hour: Option<bool>,
        locale: Option<&str>,
    ) -> Self {
        let parsed = locale.and_then(parse_locale);
        let twelve_hour = match setting {
            ClockSetting::Hour24 => false,
            ClockSetting::Hour12 => true,
            ClockSetting::System => desktop_twelve_hour.unwrap_or_else(|| {
                parsed
                    .as_ref()
                    .is_some_and(|(lang, country)| twelve_hour_locale(lang, country.as_deref()))
            }),
        };
        let day_first = parsed
            .as_ref()
            .is_some_and(|(lang, country)| !month_first_locale(lang, country.as_deref()));
        Self {
            twelve_hour,
            day_first,
        }
    }

    /// [`resolve`](Self::resolve) with the locale from the environment.
    pub fn from_env(setting: ClockSetting, desktop_twelve_hour: Option<bool>) -> Self {
        let var = |name: &str| std::env::var(name).ok();
        let (all, time, lang) = (var("LC_ALL"), var("LC_TIME"), var("LANG"));
        let locale = time_locale(all.as_deref(), time.as_deref(), lang.as_deref());
        Self::resolve(setting, desktop_twelve_hour, locale)
    }
}

/// The locale that governs times: `LC_ALL`, else `LC_TIME`, else `LANG`, skipping
/// ones that are empty.
pub fn time_locale<'a>(
    lc_all: Option<&'a str>,
    lc_time: Option<&'a str>,
    lang: Option<&'a str>,
) -> Option<&'a str> {
    [lc_all, lc_time, lang]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|v| !v.is_empty())
}

/// `("en", Some("US"))` for `en_US.UTF-8@euro`; `None` for the C locale.
fn parse_locale(locale: &str) -> Option<(String, Option<String>)> {
    let base = locale.split(['.', '@']).next()?.trim();
    if base.is_empty() || base == "C" || base == "POSIX" {
        return None;
    }
    let mut parts = base.split(['_', '-']);
    let lang = parts.next()?.to_ascii_lowercase();
    let country = parts
        .next()
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| !c.is_empty());
    Some((lang, country))
}

/// Locales whose people expect a 12-hour clock. Approximate, from glibc's and
/// CLDR's defaults; the Clock setting overrides it. Everywhere else is 24-hour.
fn twelve_hour_locale(lang: &str, country: Option<&str>) -> bool {
    match country {
        // French Canada writes 24-hour times.
        Some("CA") if lang == "fr" => false,
        Some(
            "US" | "CA" | "AU" | "NZ" | "IN" | "PH" | "SG" | "HK" | "PK" | "BD" | "MY" | "KR"
            | "TW" | "EG" | "SA" | "AE" | "CO" | "MX" | "PR" | "VE",
        ) => true,
        Some(_) => false,
        // A bare language: the one whose usual home is 12-hour.
        None => matches!(lang, "en" | "hi" | "bn" | "ur" | "ar" | "ko"),
    }
}

/// Locales that write the month before the day ("Nov 25"). Others write the day
/// first ("25 Nov").
fn month_first_locale(lang: &str, country: Option<&str>) -> bool {
    match country {
        Some("CA") => lang != "fr",
        Some("US" | "PH") => true,
        // Year-month-day locales read the month first once the year is dropped.
        _ => matches!(lang, "ja" | "zh" | "ko" | "hu") || (lang == "en" && country.is_none()),
    }
}

/// Epochs before this are not dates: a message with no usable Date header is
/// sorted by its server number instead, and a local record has none at all.
const FIRST_REAL_EPOCH: i64 = 946_684_800; // 2000-01-01

/// Whether `epoch` is a real time to show (else keep the stored label).
pub fn is_real_time(epoch: i64) -> bool {
    epoch >= FIRST_REAL_EPOCH
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recency {
    Today,
    Yesterday,
    /// Two to six days ago.
    ThisWeek,
    ThisYear,
    Older,
}

fn local_time(epoch: i64, now: &Zoned) -> Option<(Zoned, Recency)> {
    let zoned = jiff::Timestamp::from_second(epoch)
        .ok()?
        .to_zoned(now.time_zone().clone());
    let date = zoned.date();
    let today = now.date();
    let day = |n: i64| {
        today
            .checked_sub(jiff::Span::new().days(n))
            .unwrap_or(today)
    };
    let recency = if date == today {
        Recency::Today
    } else if date == day(1) {
        Recency::Yesterday
    } else if date < today && date >= day(6) {
        Recency::ThisWeek
    } else if date.year() == today.year() {
        Recency::ThisYear
    } else {
        Recency::Older
    };
    Some((zoned, recency))
}

/// The time of day: "14:05" or "2:05 PM" ("12:05 AM" just after midnight, "12:30
/// PM" at noon).
pub fn clock(t: &Zoned, twelve_hour: bool) -> String {
    if !twelve_hour {
        return t.strftime("%H:%M").to_string();
    }
    let (hour, meridiem) = match t.hour() {
        0 => (12, "AM"),
        h @ 1..=11 => (h, "AM"),
        12 => (12, "PM"),
        h => (h - 12, "PM"),
    };
    format!("{hour}:{:02} {meridiem}", t.minute())
}

/// "Nov 25" or "25 Nov".
fn month_day(t: &Zoned, style: TimeStyle) -> String {
    if style.day_first {
        format!("{} {}", t.day(), t.strftime("%b"))
    } else {
        format!("{} {}", t.strftime("%b"), t.day())
    }
}

/// The compact time for a conversation row, in `now`'s time zone: the time today,
/// "Yesterday", the weekday within the week, "Nov 25" this year, else "2024-11-03".
/// Empty if `epoch` is out of range.
pub fn list_label(epoch: i64, now: &Zoned, style: TimeStyle) -> String {
    let Some((t, recency)) = local_time(epoch, now) else {
        return String::new();
    };
    match recency {
        Recency::Today => clock(&t, style.twelve_hour),
        Recency::Yesterday => "Yesterday".to_string(),
        Recency::ThisWeek => t.strftime("%a").to_string(),
        Recency::ThisYear => month_day(&t, style),
        Recency::Older => t.strftime("%Y-%m-%d").to_string(),
    }
}

/// Like [`list_label`] but with the time of day wherever it fits: for a message's
/// header and for search results.
pub fn message_label(epoch: i64, now: &Zoned, style: TimeStyle) -> String {
    let Some((t, recency)) = local_time(epoch, now) else {
        return String::new();
    };
    let time = clock(&t, style.twelve_hour);
    match recency {
        Recency::Today => time,
        Recency::Yesterday => format!("Yesterday {time}"),
        Recency::ThisWeek => format!("{} {time}", t.strftime("%a")),
        Recency::ThisYear => format!("{} {time}", month_day(&t, style)),
        Recency::Older => format!("{} {time}", t.strftime("%Y-%m-%d")),
    }
}

/// The unabbreviated date and time, for a tooltip or the expanded header:
/// "Friday, November 27, 2026 at 2:03 PM", or "Friday, 27 November 2026 at 14:03".
pub fn full_date(epoch: i64, now: &Zoned, style: TimeStyle) -> String {
    let Some((t, _)) = local_time(epoch, now) else {
        return String::new();
    };
    let day = if style.day_first {
        format!("{} {} {}", t.day(), t.strftime("%B"), t.year())
    } else {
        format!("{} {}, {}", t.strftime("%B"), t.day(), t.year())
    };
    format!(
        "{}, {day} at {}",
        t.strftime("%A"),
        clock(&t, style.twelve_hour)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::{TimeZone, offset};

    const H24: TimeStyle = TimeStyle {
        twelve_hour: false,
        day_first: false,
    };
    const H12: TimeStyle = TimeStyle {
        twelve_hour: true,
        day_first: false,
    };
    const EU: TimeStyle = TimeStyle {
        twelve_hour: false,
        day_first: true,
    };

    fn at(tz: &TimeZone, y: i16, mo: i8, d: i8, h: i8, mi: i8) -> Zoned {
        jiff::civil::date(y, mo, d)
            .at(h, mi, 0, 0)
            .to_zoned(tz.clone())
            .unwrap()
    }

    fn est() -> TimeZone {
        TimeZone::fixed(offset(-5))
    }

    fn epoch(tz: &TimeZone, y: i16, mo: i8, d: i8, h: i8, mi: i8) -> i64 {
        at(tz, y, mo, d, h, mi).timestamp().as_second()
    }

    #[test]
    fn list_labels_are_relative_to_today() {
        let tz = est();
        // Thursday 2026-11-26 15:00.
        let now = at(&tz, 2026, 11, 26, 15, 0);
        let e = |y, mo, d, h, mi| epoch(&tz, y, mo, d, h, mi);

        assert_eq!(list_label(e(2026, 11, 26, 14, 3), &now, H24), "14:03");
        assert_eq!(list_label(e(2026, 11, 26, 0, 5), &now, H24), "00:05");
        assert_eq!(list_label(e(2026, 11, 25, 23, 59), &now, H24), "Yesterday");
        assert_eq!(list_label(e(2026, 11, 23, 9, 15), &now, H24), "Mon");
        assert_eq!(list_label(e(2026, 11, 20, 8, 0), &now, H24), "Fri");
        assert_eq!(list_label(e(2026, 11, 19, 8, 0), &now, H24), "Nov 19");
        assert_eq!(list_label(e(2026, 1, 3, 8, 0), &now, H24), "Jan 3");
        assert_eq!(list_label(e(2024, 11, 3, 14, 3), &now, H24), "2024-11-03");
        // Clock skew into tomorrow shows the date.
        assert_eq!(list_label(e(2026, 11, 27, 9, 0), &now, H24), "Nov 27");
        assert_eq!(list_label(i64::MAX, &now, H24), "");
    }

    #[test]
    fn message_labels_keep_the_time_of_day() {
        let tz = est();
        let now = at(&tz, 2026, 11, 26, 15, 0);
        let e = |y, mo, d, h, mi| epoch(&tz, y, mo, d, h, mi);

        assert_eq!(message_label(e(2026, 11, 26, 14, 3), &now, H24), "14:03");
        assert_eq!(
            message_label(e(2026, 11, 25, 21, 11), &now, H24),
            "Yesterday 21:11"
        );
        assert_eq!(
            message_label(e(2026, 11, 23, 9, 15), &now, H24),
            "Mon 09:15"
        );
        assert_eq!(
            message_label(e(2026, 11, 19, 8, 0), &now, H24),
            "Nov 19 08:00"
        );
        assert_eq!(
            message_label(e(2024, 11, 3, 14, 3), &now, H24),
            "2024-11-03 14:03"
        );

        assert_eq!(message_label(e(2026, 11, 26, 14, 3), &now, H12), "2:03 PM");
        assert_eq!(
            message_label(e(2026, 11, 25, 21, 11), &now, H12),
            "Yesterday 9:11 PM"
        );
        assert_eq!(
            message_label(e(2026, 11, 19, 8, 0), &now, EU),
            "19 Nov 08:00"
        );
    }

    #[test]
    fn the_same_epoch_relabels_after_midnight() {
        let tz = est();
        let sent = epoch(&tz, 2026, 11, 26, 18, 42);
        let evening = at(&tz, 2026, 11, 26, 23, 59);
        let after_midnight = at(&tz, 2026, 11, 27, 0, 1);
        assert_eq!(list_label(sent, &evening, H24), "18:42");
        assert_eq!(list_label(sent, &after_midnight, H24), "Yesterday");
        // Six days later it is a weekday, the seventh a date.
        let later = at(&tz, 2026, 12, 2, 8, 0);
        assert_eq!(list_label(sent, &later, H24), "Thu");
        let later = at(&tz, 2026, 12, 3, 8, 0);
        assert_eq!(list_label(sent, &later, H24), "Nov 26");
        // And a year later, a full date.
        let new_year = at(&tz, 2027, 1, 1, 8, 0);
        assert_eq!(list_label(sent, &new_year, H24), "2026-11-26");
    }

    #[test]
    fn the_new_year_is_a_day_boundary_too() {
        let tz = est();
        let nye = epoch(&tz, 2026, 12, 31, 23, 30);
        let now = at(&tz, 2027, 1, 1, 0, 10);
        assert_eq!(list_label(nye, &now, H24), "Yesterday");
        let now = at(&tz, 2027, 1, 20, 0, 10);
        assert_eq!(list_label(nye, &now, H24), "2026-12-31");
    }

    #[test]
    fn dst_changes_do_not_move_the_day() {
        // US Eastern: clocks jump forward at 02:00 on 2026-03-08 and back at 02:00
        // on 2026-11-01.
        let tz = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let sent = epoch(&tz, 2026, 3, 7, 23, 30);
        // 1h40m later in real time, but the next calendar day.
        let now = at(&tz, 2026, 3, 8, 3, 10);
        assert_eq!(list_label(sent, &now, H24), "Yesterday");
        // The evening before the end of DST: 25 hours pass, still "yesterday".
        let sent = epoch(&tz, 2026, 10, 31, 22, 0);
        let now = at(&tz, 2026, 11, 1, 23, 0);
        assert_eq!(list_label(sent, &now, H24), "Yesterday");
        // The repeated hour keeps its own times.
        let first = jiff::civil::date(2026, 11, 1)
            .at(1, 30, 0, 0)
            .to_zoned(tz.clone())
            .unwrap();
        let second = first.checked_add(jiff::Span::new().hours(1)).unwrap();
        assert_eq!(clock(&first, false), "01:30");
        assert_eq!(clock(&second, false), "01:30");
        assert_eq!(
            list_label(second.timestamp().as_second(), &now, H24),
            "01:30"
        );
        // A week that spans the change still counts calendar days.
        let sent = epoch(&tz, 2026, 3, 5, 12, 0);
        let now = at(&tz, 2026, 3, 11, 12, 0);
        assert_eq!(list_label(sent, &now, H24), "Thu");
    }

    #[test]
    fn the_time_zone_decides_the_date() {
        let tz = est();
        let now = at(&tz, 2026, 11, 26, 22, 0);
        // 02:00 UTC on the 27th is still the 26th, 21:00, in UTC-5.
        let utc = jiff::civil::date(2026, 11, 27)
            .at(2, 0, 0, 0)
            .to_zoned(TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_second();
        assert_eq!(list_label(utc, &now, H24), "21:00");
    }

    #[test]
    fn twelve_hour_edges() {
        let tz = est();
        let c = |h, mi| clock(&at(&tz, 2026, 11, 26, h, mi), true);
        assert_eq!(c(0, 0), "12:00 AM");
        assert_eq!(c(0, 5), "12:05 AM");
        assert_eq!(c(1, 0), "1:00 AM");
        assert_eq!(c(9, 7), "9:07 AM");
        assert_eq!(c(11, 59), "11:59 AM");
        assert_eq!(c(12, 0), "12:00 PM");
        assert_eq!(c(12, 30), "12:30 PM");
        assert_eq!(c(13, 0), "1:00 PM");
        assert_eq!(c(23, 59), "11:59 PM");
        let c24 = |h, mi| clock(&at(&tz, 2026, 11, 26, h, mi), false);
        assert_eq!(c24(0, 5), "00:05");
        assert_eq!(c24(12, 0), "12:00");
        assert_eq!(c24(23, 59), "23:59");
    }

    #[test]
    fn full_dates_follow_the_style() {
        let tz = est();
        let now = at(&tz, 2026, 11, 28, 9, 0);
        let e = epoch(&tz, 2026, 11, 27, 14, 3);
        assert_eq!(
            full_date(e, &now, H24),
            "Friday, November 27, 2026 at 14:03"
        );
        assert_eq!(
            full_date(e, &now, H12),
            "Friday, November 27, 2026 at 2:03 PM"
        );
        assert_eq!(full_date(e, &now, EU), "Friday, 27 November 2026 at 14:03");
        assert_eq!(full_date(i64::MAX, &now, H24), "");
    }

    #[test]
    fn only_real_epochs_are_dates() {
        assert!(!is_real_time(0));
        assert!(!is_real_time(10)); // a server number standing in for a date
        assert!(is_real_time(1_795_698_180));
    }

    fn style(setting: ClockSetting, desktop: Option<bool>, locale: &str) -> TimeStyle {
        TimeStyle::resolve(setting, desktop, Some(locale))
    }

    #[test]
    fn locales_pick_the_clock() {
        for twelve in [
            "en_US.UTF-8",
            "en_CA.UTF-8",
            "en_AU",
            "en_IN",
            "hi_IN",
            "en_NZ.UTF-8",
            "ko_KR",
            "en",
        ] {
            assert!(
                style(ClockSetting::System, None, twelve).twelve_hour,
                "{twelve}"
            );
        }
        for twenty_four in [
            "en_GB.UTF-8",
            "en_IE",
            "de_DE.UTF-8",
            "fr_FR",
            "fr_CA.UTF-8",
            "es_ES",
            "ja_JP.UTF-8",
            "pt_BR",
            "ru_RU",
            "sv_SE",
            "C",
            "POSIX",
            "",
        ] {
            assert!(
                !style(ClockSetting::System, None, twenty_four).twelve_hour,
                "{twenty_four}"
            );
        }
        assert!(!TimeStyle::resolve(ClockSetting::System, None, None).twelve_hour);
    }

    #[test]
    fn the_setting_beats_the_desktop_beats_the_locale() {
        // The locale says 12-hour.
        assert!(style(ClockSetting::System, None, "en_US.UTF-8").twelve_hour);
        // The desktop's choice wins over the locale, both ways.
        assert!(!style(ClockSetting::System, Some(false), "en_US.UTF-8").twelve_hour);
        assert!(style(ClockSetting::System, Some(true), "de_DE.UTF-8").twelve_hour);
        // The setting wins over both.
        assert!(!style(ClockSetting::Hour24, Some(true), "en_US.UTF-8").twelve_hour);
        assert!(style(ClockSetting::Hour12, Some(false), "de_DE.UTF-8").twelve_hour);
    }

    #[test]
    fn locales_pick_the_date_order() {
        assert!(!style(ClockSetting::System, None, "en_US.UTF-8").day_first);
        assert!(!style(ClockSetting::System, None, "en_CA").day_first);
        assert!(style(ClockSetting::System, None, "fr_CA").day_first);
        assert!(style(ClockSetting::System, None, "en_GB.UTF-8").day_first);
        assert!(style(ClockSetting::System, None, "en_AU").day_first);
        assert!(style(ClockSetting::System, None, "de_DE").day_first);
        assert!(style(ClockSetting::System, None, "fr_FR").day_first);
        assert!(!style(ClockSetting::System, None, "ja_JP").day_first);
        // Unknown locales keep "Nov 25".
        assert!(!style(ClockSetting::System, None, "C").day_first);
        assert!(!style(ClockSetting::System, None, "").day_first);
        assert!(!TimeStyle::resolve(ClockSetting::System, None, None).day_first);
        // The clock setting leaves the date order alone.
        assert!(style(ClockSetting::Hour12, None, "de_DE").day_first);
    }

    #[test]
    fn the_locale_comes_from_the_usual_variables() {
        assert_eq!(
            time_locale(None, None, Some("en_US.UTF-8")),
            Some("en_US.UTF-8")
        );
        assert_eq!(
            time_locale(None, Some("de_DE"), Some("en_US")),
            Some("de_DE")
        );
        assert_eq!(
            time_locale(Some("fr_FR"), Some("de_DE"), Some("en_US")),
            Some("fr_FR")
        );
        assert_eq!(
            time_locale(Some(""), Some(" "), Some("en_GB")),
            Some("en_GB")
        );
        assert_eq!(time_locale(None, None, None), None);
    }

    #[test]
    fn locale_parsing_handles_modifiers_and_hyphens() {
        assert_eq!(
            parse_locale("en_US.UTF-8@x"),
            Some(("en".into(), Some("US".into())))
        );
        assert_eq!(
            parse_locale("en-gb"),
            Some(("en".into(), Some("GB".into())))
        );
        assert_eq!(parse_locale("de"), Some(("de".into(), None)));
        assert_eq!(parse_locale("C.UTF-8"), None);
    }

    #[test]
    fn the_setting_reads_old_and_unknown_values() {
        #[derive(Deserialize, Serialize)]
        struct W {
            #[serde(default)]
            clock: ClockSetting,
        }
        assert_eq!(toml::from_str::<W>("").unwrap().clock, ClockSetting::System);
        assert_eq!(
            toml::from_str::<W>("clock = \"12h\"").unwrap().clock,
            ClockSetting::Hour12
        );
        assert_eq!(
            toml::from_str::<W>("clock = \"24h\"").unwrap().clock,
            ClockSetting::Hour24
        );
        assert_eq!(
            toml::from_str::<W>("clock = \"metric\"").unwrap().clock,
            ClockSetting::System
        );
        assert_eq!(
            toml::to_string(&W {
                clock: ClockSetting::Hour12
            })
            .unwrap()
            .trim(),
            "clock = \"12h\""
        );
    }
}
