//! Meeting invitations: the iCalendar part (RFC 5545) an invitation carries by
//! mail (iMIP, RFC 6047), read for the reader's card, and the iTIP reply
//! (RFC 5546) that answers it.
//!
//! The input is untrusted. The reader is small and defensive: it caps the input
//! and its lines, never panics, and keeps only what the card shows and what a
//! reply has to echo. Times resolve through jiff's time zone database. Outlook's
//! Windows zone names map to IANA ones; a zone neither knows is worked out from
//! the invitation's own VTIMEZONE for the event's date, and failing that the
//! wall time is shown with the zone's name, never converted on a guess.
//!
//! What a person answered is kept in [`InviteAnswers`], a small file in the state
//! folder, so the card can say "You accepted" without a change to the mail cache.

use crate::identity::same_address;
use crate::when::{TimeStyle, clock};
use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::{Offset, TimeZone};
use jiff::{Span, Timestamp, Zoned};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The largest calendar part read.
pub const MAX_ICS_BYTES: usize = 1024 * 1024;
/// The most content lines read (after unfolding).
const MAX_LINES: usize = 20_000;
/// The most attendees kept; more are counted but not listed.
const MAX_ATTENDEES: usize = 1_000;
/// The deepest nesting of components followed.
const MAX_DEPTH: usize = 8;
/// The most VTIMEZONE blocks kept.
const MAX_TIMEZONES: usize = 16;
/// The most parameters kept on one line.
const MAX_PARAMS: usize = 32;
/// The longest zone name looked up.
const MAX_TZID_LEN: usize = 128;
/// The most answers remembered; the oldest go first.
const MAX_SAVED_ANSWERS: usize = 2_000;

/// What the calendar part is for (its `METHOD`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// An event to look at, nothing to answer (also a file without a METHOD).
    Publish,
    /// An invitation that asks for an answer.
    Request,
    /// Someone's answer to an invitation.
    Reply,
    /// The organizer called the event off.
    Cancel,
    /// ADD, REFRESH, COUNTER, DECLINECOUNTER or anything else.
    Other(String),
}

impl Method {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_uppercase().as_str() {
            "" | "PUBLISH" => Self::Publish,
            "REQUEST" => Self::Request,
            "REPLY" => Self::Reply,
            "CANCEL" => Self::Cancel,
            other => Self::Other(other.chars().take(32).collect()),
        }
    }
}

/// An attendee's answer (`PARTSTAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING-KEBAB-CASE")]
pub enum PartStat {
    NeedsAction,
    Accepted,
    Tentative,
    Declined,
    Delegated,
}

impl PartStat {
    /// Unknown values read as NEEDS-ACTION, as RFC 5545 asks.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_uppercase().as_str() {
            "ACCEPTED" => Self::Accepted,
            "TENTATIVE" => Self::Tentative,
            "DECLINED" => Self::Declined,
            "DELEGATED" => Self::Delegated,
            _ => Self::NeedsAction,
        }
    }

    pub fn as_ical(self) -> &'static str {
        match self {
            Self::NeedsAction => "NEEDS-ACTION",
            Self::Accepted => "ACCEPTED",
            Self::Tentative => "TENTATIVE",
            Self::Declined => "DECLINED",
            Self::Delegated => "DELEGATED",
        }
    }

    /// What starts a reply's subject: "Accepted: Design review".
    pub fn subject_prefix(self) -> &'static str {
        match self {
            Self::Accepted => "Accepted",
            Self::Tentative => "Tentative",
            Self::Declined => "Declined",
            Self::Delegated => "Delegated",
            Self::NeedsAction => "Re",
        }
    }

    /// "accepted", for "Ana accepted" and "You accepted".
    pub fn past_tense(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Tentative => "said maybe",
            Self::Declined => "declined",
            Self::Delegated => "delegated",
            Self::NeedsAction => "replied",
        }
    }

    /// An attendee's answer in the card's list.
    pub fn label(self) -> &'static str {
        match self {
            Self::Accepted => "Accepted",
            Self::Tentative => "Maybe",
            Self::Declined => "Declined",
            Self::Delegated => "Delegated",
            Self::NeedsAction => "No answer yet",
        }
    }
}

/// An attendee's part in the meeting (`ROLE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Chair,
    Required,
    Optional,
    NonParticipant,
}

impl Role {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_uppercase().as_str() {
            "CHAIR" => Self::Chair,
            "OPT-PARTICIPANT" => Self::Optional,
            "NON-PARTICIPANT" => Self::NonParticipant,
            _ => Self::Required,
        }
    }
}

/// The organizer: an address and, when given, a name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Person {
    /// Empty when the invitation gives no usable address.
    pub email: String,
    pub name: Option<String>,
}

impl Person {
    /// The name, else the address.
    pub fn display(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.email)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attendee {
    /// Empty when the invitation gives no usable address.
    pub email: String,
    pub name: Option<String>,
    pub partstat: PartStat,
    /// The organizer asked for an answer.
    pub rsvp: bool,
    pub role: Role,
    /// A room or a piece of equipment rather than a person (`CUTYPE`).
    pub resource: bool,
}

impl Attendee {
    /// The name, else the address.
    pub fn display(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.email)
    }
}

/// When an event starts or ends.
#[derive(Debug, Clone, PartialEq)]
pub enum EventTime {
    /// A moment: given in UTC (`zone` is `None`), or in a zone that resolved.
    /// `zone` names that zone for people ("New York").
    At { time: Zoned, zone: Option<String> },
    /// The same wall time wherever one is (no zone given).
    Floating(DateTime),
    /// A wall time in a zone that could not be worked out: shown as given, with
    /// the zone's name, and never converted.
    Unresolved { wall: DateTime, zone: String },
    /// A whole day.
    AllDay(Date),
}

/// A property as the invitation wrote it, for echoing in a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawProperty {
    /// The parameters with their leading `;`, as written (e.g. `;TZID=Europe/Berlin`).
    pub params: String,
    pub value: String,
    pub tzid: Option<String>,
}

/// One VTIMEZONE block: its name, how its offsets change, and its lines.
#[derive(Debug, Clone, Default)]
struct VTimezone {
    tzid: String,
    observances: Vec<Observance>,
    /// The block as written (unfolded), for echoing in a reply.
    raw: Vec<String>,
}

/// A STANDARD or DAYLIGHT part of a VTIMEZONE.
#[derive(Debug, Clone, Default)]
struct Observance {
    /// When it first applies, as a wall time.
    start: Option<DateTime>,
    offset_to: Option<Offset>,
    rrule: Option<String>,
    rdates: Vec<DateTime>,
}

/// A meeting invitation, or an answer to one, read from its calendar part.
#[derive(Debug, Clone)]
pub struct Invite {
    pub method: Method,
    pub uid: String,
    pub sequence: u32,
    pub summary: Option<String>,
    pub location: Option<String>,
    pub description: Option<String>,
    /// `CONFIRMED`, `TENTATIVE` or `CANCELLED`, uppercase.
    pub status: Option<String>,
    pub url: Option<String>,
    pub start: Option<EventTime>,
    /// `None` for an event without a length (it starts and that is all).
    pub end: Option<EventTime>,
    /// The repeat rule as written, for [`repeat_summary`].
    pub rrule: Option<String>,
    pub organizer: Option<Person>,
    pub attendees: Vec<Attendee>,
    /// ATTENDEE lines past [`MAX_ATTENDEES`], counted but not kept.
    pub more_attendees: usize,
    /// Set when the invitation is about one occurrence of a series.
    pub recurrence_id: Option<RawProperty>,
    dtstart_raw: Option<RawProperty>,
    /// Meeting links from Google's and Microsoft's own properties.
    conference: Vec<String>,
    timezones: Vec<VTimezone>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InviteError {
    #[error("the calendar is larger than 1 MB")]
    TooLarge,
    #[error("the calendar has too many lines")]
    TooManyLines,
    #[error("the calendar has no event")]
    NoEvent,
}

// ---- reading ----------------------------------------------------------------

/// One content line: `NAME;PARAM=value:value`.
#[derive(Debug, Clone)]
struct ContentLine {
    /// Uppercase.
    name: String,
    /// Uppercase names, unquoted values (several joined by `,`).
    params: Vec<(String, String)>,
    /// The parameters as written, from the first `;` up to the `:`.
    raw_params: String,
    value: String,
}

impl ContentLine {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn raw(&self) -> RawProperty {
        RawProperty {
            params: self.raw_params.clone(),
            value: self.value.trim().to_string(),
            tzid: self
                .param("TZID")
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string),
        }
    }
}

/// Joins folded lines (a line that starts with a space or tab continues the one
/// before). Works on bytes, so a character folded in the middle of its UTF-8
/// bytes comes back whole.
fn unfold(input: &[u8]) -> Result<Vec<String>, InviteError> {
    let mut logical: Vec<Vec<u8>> = Vec::new();
    for physical in input.split(|&b| b == b'\n') {
        let mut line = physical;
        while let Some((&b'\r', rest)) = line.split_last() {
            line = rest;
        }
        match line.first() {
            Some(b' ' | b'\t') if !logical.is_empty() => {
                if let Some(last) = logical.last_mut() {
                    last.extend_from_slice(&line[1..]);
                }
            }
            _ if line.iter().all(u8::is_ascii_whitespace) => {}
            _ => {
                if logical.len() >= MAX_LINES {
                    return Err(InviteError::TooManyLines);
                }
                logical.push(line.to_vec());
            }
        }
    }
    Ok(logical
        .into_iter()
        .map(|l| String::from_utf8_lossy(&l).into_owned())
        .collect())
}

/// RFC 6868's escapes in parameter values: `^n`, `^^` and `^'`.
fn decode_caret(value: &str) -> String {
    if !value.contains('^') {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '^' {
            match chars.peek() {
                Some('n') | Some('N') => {
                    out.push('\n');
                    chars.next();
                }
                Some('^') => {
                    out.push('^');
                    chars.next();
                }
                Some('\'') => {
                    out.push('"');
                    chars.next();
                }
                _ => out.push('^'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Splits one unfolded line into its name, parameters and value. `None` for a
/// line that isn't one (no name, no `:`, an unclosed quote).
fn parse_line(line: &str) -> Option<ContentLine> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] != b';' && bytes[i] != b':' {
        i += 1;
    }
    let name = line[..i].trim();
    if name.is_empty() || i >= bytes.len() {
        return None;
    }
    let name = name.to_ascii_uppercase();
    let params_start = i;
    let mut params = Vec::new();
    while i < bytes.len() && bytes[i] == b';' {
        i += 1;
        let name_start = i;
        while i < bytes.len() && !matches!(bytes[i], b'=' | b';' | b':') {
            i += 1;
        }
        let param_name = line[name_start..i].trim().to_ascii_uppercase();
        let mut values: Vec<String> = Vec::new();
        if i < bytes.len() && bytes[i] == b'=' {
            loop {
                // Past the `=`, or the `,` between values.
                i += 1;
                if i < bytes.len() && bytes[i] == b'"' {
                    let start = i + 1;
                    let end = start + line[start..].find('"')?;
                    values.push(decode_caret(&line[start..end]));
                    i = end + 1;
                    while i < bytes.len() && !matches!(bytes[i], b',' | b';' | b':') {
                        i += 1;
                    }
                } else {
                    let start = i;
                    while i < bytes.len() && !matches!(bytes[i], b',' | b';' | b':') {
                        i += 1;
                    }
                    values.push(decode_caret(&line[start..i]));
                }
                if i < bytes.len() && bytes[i] == b',' {
                    continue;
                }
                break;
            }
        }
        if params.len() < MAX_PARAMS {
            params.push((param_name, values.join(",")));
        }
    }
    if i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    Some(ContentLine {
        name,
        params,
        raw_params: line[params_start..i].to_string(),
        value: line[i + 1..].to_string(),
    })
}

/// A TEXT value with its escapes undone: `\n`, `\,`, `\;`, `\\`.
fn unescape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A text property's value, unescaped and trimmed; `None` when blank.
fn text_value(value: &str) -> Option<String> {
    let text = unescape_text(value);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `YYYYMMDD`.
fn parse_date(value: &str) -> Option<Date> {
    let s = value.trim();
    if s.len() != 8 || !s.is_ascii() {
        return None;
    }
    let year = digits(&s[0..4])?;
    let month = digits(&s[4..6])?;
    let day = digits(&s[6..8])?;
    Date::new(year as i16, month as i8, day as i8).ok()
}

/// `YYYYMMDDTHHMMSS`, with `Z` for UTC. Returns the wall time and whether it was UTC.
fn parse_datetime(value: &str) -> Option<(DateTime, bool)> {
    let s = value.trim();
    if !s.is_ascii() {
        return None;
    }
    let (body, utc) = match s.strip_suffix(['Z', 'z']) {
        Some(body) => (body, true),
        None => (s, false),
    };
    if !(body.len() == 15 || body.len() == 13) || !matches!(body.as_bytes()[8], b'T' | b't') {
        return None;
    }
    let date = parse_date(&body[0..8])?;
    let hour = digits(&body[9..11])?;
    let minute = digits(&body[11..13])?;
    let second = if body.len() == 15 {
        digits(&body[13..15])?
    } else {
        0
    };
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let time = jiff::civil::Time::new(hour as i8, minute as i8, second.min(59) as i8, 0).ok()?;
    Some((date.to_datetime(time), utc))
}

/// `+0100`, `-0500`, `+053000`.
fn parse_offset(value: &str) -> Option<Offset> {
    let s = value.trim();
    if !s.is_ascii() || !(s.len() == 5 || s.len() == 7) {
        return None;
    }
    let sign = match &s[0..1] {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let hours = digits(&s[1..3])?;
    let minutes = digits(&s[3..5])?;
    let seconds = if s.len() == 7 { digits(&s[5..7])? } else { 0 };
    if hours > 25 || minutes > 59 || seconds > 59 {
        return None;
    }
    Offset::from_seconds(sign * (hours * 3600 + minutes * 60 + seconds) as i32).ok()
}

fn parse_weekday(code: &str) -> Option<Weekday> {
    Some(match code.trim().to_ascii_uppercase().as_str() {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    })
}

/// `2SU`, `-1FR`, `+1MO` or `TU`: the ordinal (0 for none) and the day.
fn parse_byday(code: &str) -> Option<(i8, Weekday)> {
    let code = code.trim();
    if code.len() < 2 || !code.is_ascii() {
        return None;
    }
    let (ordinal, day) = code.split_at(code.len() - 2);
    let weekday = parse_weekday(day)?;
    let ordinal = match ordinal {
        "" => 0,
        n => {
            let n: i8 = n.strip_prefix('+').unwrap_or(n).parse().ok()?;
            if n == 0 || !(-53..=53).contains(&n) {
                return None;
            }
            n
        }
    };
    Some((ordinal, weekday))
}

/// The address of a `mailto:` value, else the `EMAIL` parameter, else a bare
/// address. Empty when there is none.
fn person_email(line: &ContentLine) -> String {
    let strip = |v: &str| -> Option<String> {
        let v = v.trim();
        let prefix = v.get(..7)?;
        prefix
            .eq_ignore_ascii_case("mailto:")
            .then(|| v[7..].trim().to_string())
    };
    let bare = |v: &str| {
        let v = v.trim();
        (v.contains('@') && !v.contains(':') && !v.contains(char::is_whitespace))
            .then(|| v.to_string())
    };
    let email = strip(&line.value)
        .or_else(|| {
            line.param("EMAIL")
                .and_then(|e| strip(e).or_else(|| bare(e)))
        })
        .or_else(|| bare(&line.value))
        .unwrap_or_default();
    email.chars().take(320).collect()
}

fn person_name(line: &ContentLine) -> Option<String> {
    let name = line.param("CN")?.trim().trim_matches('"').trim();
    (!name.is_empty()).then(|| name.chars().take(200).collect())
}

/// The DTSTART, DTEND or RECURRENCE-ID line, read before the zones it names are known.
#[derive(Debug, Clone)]
struct TimeLine {
    value: String,
    tzid: Option<String>,
    all_day: bool,
}

impl TimeLine {
    fn of(line: &ContentLine) -> Self {
        Self {
            value: line.value.trim().to_string(),
            tzid: line
                .param("TZID")
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
            all_day: line
                .param("VALUE")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("DATE")),
        }
    }
}

#[derive(Default)]
struct EventLines {
    uid: Option<String>,
    sequence: u32,
    summary: Option<String>,
    location: Option<String>,
    description: Option<String>,
    status: Option<String>,
    url: Option<String>,
    dtstart: Option<TimeLine>,
    dtstart_raw: Option<RawProperty>,
    dtend: Option<TimeLine>,
    duration: Option<Span>,
    rrule: Option<String>,
    organizer: Option<Person>,
    attendees: Vec<Attendee>,
    more_attendees: usize,
    recurrence_id: Option<RawProperty>,
    conference: Vec<String>,
}

impl EventLines {
    fn take(&mut self, line: &ContentLine) {
        match line.name.as_str() {
            "UID" => self.uid = text_value(&line.value),
            "SEQUENCE" => {
                self.sequence = line.value.trim().parse::<u32>().unwrap_or(0);
            }
            "SUMMARY" => self.summary = text_value(&line.value),
            "LOCATION" => self.location = text_value(&line.value),
            "DESCRIPTION" => self.description = text_value(&line.value),
            "STATUS" => {
                self.status = Some(line.value.trim().to_ascii_uppercase()).filter(|s| !s.is_empty())
            }
            "URL" => {
                self.url = Some(line.value.trim().to_string()).filter(|s| !s.is_empty());
            }
            "DTSTART" => {
                self.dtstart = Some(TimeLine::of(line));
                self.dtstart_raw = Some(line.raw());
            }
            "DTEND" => self.dtend = Some(TimeLine::of(line)),
            "DURATION" => {
                self.duration = line
                    .value
                    .trim()
                    .parse::<Span>()
                    .ok()
                    .filter(|s| !s.is_negative());
            }
            "RRULE" => {
                self.rrule = Some(line.value.trim().to_string()).filter(|s| !s.is_empty());
            }
            "RECURRENCE-ID" => self.recurrence_id = Some(line.raw()),
            "ORGANIZER" => {
                self.organizer = Some(Person {
                    email: person_email(line),
                    name: person_name(line),
                });
            }
            "ATTENDEE" => {
                if self.attendees.len() >= MAX_ATTENDEES {
                    self.more_attendees += 1;
                    return;
                }
                let cutype = line
                    .param("CUTYPE")
                    .unwrap_or("")
                    .trim()
                    .to_ascii_uppercase();
                self.attendees.push(Attendee {
                    email: person_email(line),
                    name: person_name(line),
                    partstat: PartStat::parse(line.param("PARTSTAT").unwrap_or("")),
                    rsvp: line
                        .param("RSVP")
                        .is_some_and(|v| v.trim().eq_ignore_ascii_case("TRUE")),
                    role: Role::parse(line.param("ROLE").unwrap_or("")),
                    resource: matches!(cutype.as_str(), "ROOM" | "RESOURCE"),
                });
            }
            "X-GOOGLE-CONFERENCE"
            | "X-MICROSOFT-SKYPETEAMSMEETINGURL"
            | "X-MICROSOFT-ONLINEMEETINGCONFLINK"
            | "X-MICROSOFT-ONLINEMEETINGEXTERNALLINK"
                if self.conference.len() < 8 =>
            {
                self.conference.push(unescape_text(line.value.trim()));
            }
            _ => {}
        }
    }
}

/// Reads the calendar part of an invitation. Errors on an oversized input or one
/// without an event; never panics.
pub fn parse(bytes: &[u8]) -> Result<Invite, InviteError> {
    if bytes.len() > MAX_ICS_BYTES {
        return Err(InviteError::TooLarge);
    }
    let lines = unfold(bytes)?;
    let mut stack: Vec<String> = Vec::new();
    let mut method = Method::Publish;
    let mut event: Option<EventLines> = None;
    // Where the first VEVENT sits in `stack` while it is open.
    let mut event_level: Option<usize> = None;
    let mut timezones: Vec<VTimezone> = Vec::new();
    let mut zone: Option<VTimezone> = None;
    let mut observance: Option<Observance> = None;

    for text in &lines {
        let Some(line) = parse_line(text) else {
            continue;
        };
        if let Some(tz) = zone.as_mut()
            && tz.raw.len() < 400
        {
            tz.raw.push(text.clone());
        }
        match line.name.as_str() {
            "BEGIN" => {
                if stack.len() >= MAX_DEPTH {
                    continue;
                }
                let component = line.value.trim().to_ascii_uppercase();
                let parent = stack.last().map(String::as_str);
                match component.as_str() {
                    "VEVENT" if event.is_none() && matches!(parent, None | Some("VCALENDAR")) => {
                        event = Some(EventLines::default());
                        event_level = Some(stack.len());
                    }
                    "VTIMEZONE"
                        if zone.is_none()
                            && timezones.len() < MAX_TIMEZONES
                            && matches!(parent, None | Some("VCALENDAR")) =>
                    {
                        zone = Some(VTimezone {
                            raw: vec![text.clone()],
                            ..VTimezone::default()
                        });
                    }
                    "STANDARD" | "DAYLIGHT" if parent == Some("VTIMEZONE") && zone.is_some() => {
                        observance = Some(Observance::default());
                    }
                    _ => {}
                }
                stack.push(component);
            }
            "END" => {
                let component = line.value.trim().to_ascii_uppercase();
                let Some(at) = stack.iter().rposition(|c| *c == component) else {
                    continue;
                };
                stack.truncate(at);
                if event_level.is_some_and(|level| stack.len() <= level) {
                    event_level = None;
                }
                if observance.is_some()
                    && !stack.iter().any(|c| c == "STANDARD" || c == "DAYLIGHT")
                    && let (Some(obs), Some(tz)) = (observance.take(), zone.as_mut())
                    && tz.observances.len() < 16
                {
                    tz.observances.push(obs);
                }
                if zone.is_some()
                    && !stack.iter().any(|c| c == "VTIMEZONE")
                    && let Some(tz) = zone.take()
                    && !tz.tzid.is_empty()
                {
                    timezones.push(tz);
                }
            }
            _ => match stack.last().map(String::as_str) {
                Some("VEVENT") if event_level == Some(stack.len() - 1) => {
                    if let Some(ev) = event.as_mut() {
                        ev.take(&line);
                    }
                }
                Some("VCALENDAR") if line.name == "METHOD" => method = Method::parse(&line.value),
                Some("VTIMEZONE") if line.name == "TZID" => {
                    if let Some(tz) = zone.as_mut() {
                        tz.tzid = line.value.trim().chars().take(MAX_TZID_LEN).collect();
                    }
                }
                Some("STANDARD" | "DAYLIGHT") => {
                    if let Some(obs) = observance.as_mut() {
                        match line.name.as_str() {
                            "DTSTART" => obs.start = parse_datetime(&line.value).map(|(dt, _)| dt),
                            "TZOFFSETTO" => obs.offset_to = parse_offset(&line.value),
                            "RRULE" => obs.rrule = Some(line.value.trim().to_string()),
                            "RDATE" => {
                                for v in line.value.split(',').take(64) {
                                    if let Some((dt, _)) = parse_datetime(v) {
                                        obs.rdates.push(dt);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
        }
    }

    let ev = event.ok_or(InviteError::NoEvent)?;
    if ev.uid.is_none() && ev.dtstart.is_none() && ev.summary.is_none() {
        return Err(InviteError::NoEvent);
    }
    let start = ev
        .dtstart
        .as_ref()
        .and_then(|t| resolve_time(t, &timezones));
    let end = match (&ev.dtend, ev.duration, &start) {
        (Some(t), _, _) => resolve_time(t, &timezones),
        (None, Some(span), Some(start)) => add_span(start, span),
        (None, None, Some(EventTime::AllDay(day))) => day
            .checked_add(Span::new().days(1))
            .ok()
            .map(EventTime::AllDay),
        _ => None,
    };
    Ok(Invite {
        method,
        uid: ev.uid.unwrap_or_default(),
        sequence: ev.sequence,
        summary: ev.summary,
        location: ev.location,
        description: ev.description,
        status: ev.status,
        url: ev.url,
        start,
        end,
        rrule: ev.rrule,
        organizer: ev.organizer,
        attendees: ev.attendees,
        more_attendees: ev.more_attendees,
        recurrence_id: ev.recurrence_id,
        dtstart_raw: ev.dtstart_raw,
        conference: ev.conference,
        timezones,
    })
}

fn add_span(start: &EventTime, span: Span) -> Option<EventTime> {
    Some(match start {
        EventTime::At { time, zone } => EventTime::At {
            time: time.checked_add(span).ok()?,
            zone: zone.clone(),
        },
        EventTime::Floating(dt) => EventTime::Floating(dt.checked_add(span).ok()?),
        EventTime::Unresolved { wall, zone } => EventTime::Unresolved {
            wall: wall.checked_add(span).ok()?,
            zone: zone.clone(),
        },
        EventTime::AllDay(day) => EventTime::AllDay(day.checked_add(span).ok()?),
    })
}

fn resolve_time(line: &TimeLine, timezones: &[VTimezone]) -> Option<EventTime> {
    if line.all_day || line.value.len() == 8 {
        return parse_date(&line.value).map(EventTime::AllDay);
    }
    let (wall, utc) = parse_datetime(&line.value)?;
    if utc {
        return Some(EventTime::At {
            time: wall.to_zoned(TimeZone::UTC).ok()?,
            zone: None,
        });
    }
    let Some(tzid) = &line.tzid else {
        return Some(EventTime::Floating(wall));
    };
    match resolve_zone(tzid, wall, timezones) {
        Some((tz, label)) => match wall.to_zoned(tz) {
            Ok(time) => Some(EventTime::At {
                time,
                zone: Some(label),
            }),
            Err(_) => Some(EventTime::Unresolved {
                wall,
                zone: zone_label_of_tzid(tzid),
            }),
        },
        None => Some(EventTime::Unresolved {
            wall,
            zone: zone_label_of_tzid(tzid),
        }),
    }
}

/// The time zone a TZID names, and what to call it: an IANA name, a Windows
/// name, an IANA name behind a path prefix (`/mozilla.org/…/Europe/Berlin`), else
/// the invitation's own VTIMEZONE for that wall time.
fn resolve_zone(tzid: &str, wall: DateTime, timezones: &[VTimezone]) -> Option<(TimeZone, String)> {
    let name = tzid.trim().trim_matches('"').trim();
    if name.is_empty() || name.len() > MAX_TZID_LEN {
        return None;
    }
    let iana = |candidate: &str| -> Option<(TimeZone, String)> {
        if candidate.is_empty() || !candidate.is_ascii() || candidate.contains("..") {
            return None;
        }
        let tz = jiff::tz::db().get(candidate).ok()?;
        let label = zone_label(tz.iana_name().unwrap_or(candidate), &tz, wall);
        Some((tz, label))
    };
    if let Some(found) = iana(name) {
        return Some(found);
    }
    if let Some(found) = windows_zone(name).and_then(iana) {
        return Some(found);
    }
    for (at, _) in name.match_indices('/') {
        let suffix = &name[at + 1..];
        if suffix.contains('/')
            && let Some(found) = iana(suffix)
        {
            return Some(found);
        }
    }
    let vtz = timezones
        .iter()
        .find(|t| t.tzid == tzid || t.tzid == name)?;
    let offset = vtz.offset_at(wall)?;
    Some((TimeZone::fixed(offset), zone_label_of_tzid(name)))
}

/// "New York" for America/New_York, "UTC−5" for Etc/GMT+5.
fn zone_label(iana: &str, tz: &TimeZone, wall: DateTime) -> String {
    let upper = iana.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "UTC" | "ETC/UTC" | "ETC/UCT" | "ETC/GMT" | "GMT" | "ETC/UNIVERSAL" | "ETC/ZULU" | "ZULU"
    ) {
        return "UTC".to_string();
    }
    if upper.starts_with("ETC/") || !iana.contains('/') {
        let offset = wall
            .to_zoned(tz.clone())
            .map(|z| z.offset())
            .unwrap_or(Offset::UTC);
        return utc_offset_label(offset);
    }
    iana.rsplit('/').next().unwrap_or(iana).replace('_', " ")
}

/// "UTC+1", "UTC−5", "UTC+5:30".
fn utc_offset_label(offset: Offset) -> String {
    let secs = offset.seconds();
    let sign = if secs < 0 { '\u{2212}' } else { '+' };
    let secs = secs.unsigned_abs();
    let (h, m) = (secs / 3600, (secs % 3600) / 60);
    if m == 0 {
        format!("UTC{sign}{h}")
    } else {
        format!("UTC{sign}{h}:{m:02}")
    }
}

/// What to call a zone known only by its TZID: Outlook's "(UTC+01:00) Amsterdam,
/// Berlin, …" becomes "Amsterdam", a path its last part, else the name itself.
fn zone_label_of_tzid(tzid: &str) -> String {
    let name = tzid.trim().trim_matches('"').trim();
    let label = if let Some(rest) = name
        .strip_prefix("(UTC")
        .or_else(|| name.strip_prefix("(GMT"))
        .and_then(|r| r.split_once(')'))
        .map(|(_, rest)| rest.trim())
    {
        rest.split(',').next().unwrap_or(rest).trim().to_string()
    } else if name.contains('/') {
        name.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(name)
            .replace('_', " ")
    } else {
        name.to_string()
    };
    let label = if label.is_empty() {
        name.to_string()
    } else {
        label
    };
    label.chars().take(40).collect()
}

/// The IANA zone for one of Windows' zone names, as Outlook and Exchange write
/// them (CLDR's windowsZones, the territory-001 entries most mail comes from).
pub fn windows_zone(name: &str) -> Option<&'static str> {
    const ZONES: &[(&str, &str)] = &[
        ("Dateline Standard Time", "Etc/GMT+12"),
        ("UTC-11", "Etc/GMT+11"),
        ("Hawaiian Standard Time", "Pacific/Honolulu"),
        ("Alaskan Standard Time", "America/Anchorage"),
        ("Pacific Standard Time", "America/Los_Angeles"),
        ("Pacific Standard Time (Mexico)", "America/Tijuana"),
        ("US Mountain Standard Time", "America/Phoenix"),
        ("Mountain Standard Time", "America/Denver"),
        ("Mountain Standard Time (Mexico)", "America/Mazatlan"),
        ("Central Standard Time", "America/Chicago"),
        ("Central Standard Time (Mexico)", "America/Mexico_City"),
        ("Central America Standard Time", "America/Guatemala"),
        ("Canada Central Standard Time", "America/Regina"),
        ("Eastern Standard Time", "America/New_York"),
        ("US Eastern Standard Time", "America/Indiana/Indianapolis"),
        ("SA Pacific Standard Time", "America/Bogota"),
        ("Venezuela Standard Time", "America/Caracas"),
        ("Atlantic Standard Time", "America/Halifax"),
        ("Pacific SA Standard Time", "America/Santiago"),
        ("Newfoundland Standard Time", "America/St_Johns"),
        ("E. South America Standard Time", "America/Sao_Paulo"),
        ("Argentina Standard Time", "America/Argentina/Buenos_Aires"),
        ("UTC-02", "Etc/GMT+2"),
        ("Azores Standard Time", "Atlantic/Azores"),
        ("UTC", "Etc/UTC"),
        ("Coordinated Universal Time", "Etc/UTC"),
        ("GMT Standard Time", "Europe/London"),
        ("Greenwich Standard Time", "Atlantic/Reykjavik"),
        ("Morocco Standard Time", "Africa/Casablanca"),
        ("W. Europe Standard Time", "Europe/Berlin"),
        ("Central Europe Standard Time", "Europe/Budapest"),
        ("Romance Standard Time", "Europe/Paris"),
        ("Central European Standard Time", "Europe/Warsaw"),
        ("W. Central Africa Standard Time", "Africa/Lagos"),
        ("GTB Standard Time", "Europe/Bucharest"),
        ("E. Europe Standard Time", "Europe/Chisinau"),
        ("FLE Standard Time", "Europe/Kyiv"),
        ("Israel Standard Time", "Asia/Jerusalem"),
        ("Egypt Standard Time", "Africa/Cairo"),
        ("South Africa Standard Time", "Africa/Johannesburg"),
        ("Turkey Standard Time", "Europe/Istanbul"),
        ("Russian Standard Time", "Europe/Moscow"),
        ("Arab Standard Time", "Asia/Riyadh"),
        ("E. Africa Standard Time", "Africa/Nairobi"),
        ("Iran Standard Time", "Asia/Tehran"),
        ("Arabian Standard Time", "Asia/Dubai"),
        ("Pakistan Standard Time", "Asia/Karachi"),
        ("West Asia Standard Time", "Asia/Tashkent"),
        ("India Standard Time", "Asia/Kolkata"),
        ("Sri Lanka Standard Time", "Asia/Colombo"),
        ("Nepal Standard Time", "Asia/Kathmandu"),
        ("Bangladesh Standard Time", "Asia/Dhaka"),
        ("Myanmar Standard Time", "Asia/Yangon"),
        ("SE Asia Standard Time", "Asia/Bangkok"),
        ("North Asia Standard Time", "Asia/Krasnoyarsk"),
        ("China Standard Time", "Asia/Shanghai"),
        ("Singapore Standard Time", "Asia/Singapore"),
        ("Taipei Standard Time", "Asia/Taipei"),
        ("W. Australia Standard Time", "Australia/Perth"),
        ("Tokyo Standard Time", "Asia/Tokyo"),
        ("Korea Standard Time", "Asia/Seoul"),
        ("Cen. Australia Standard Time", "Australia/Adelaide"),
        ("AUS Central Standard Time", "Australia/Darwin"),
        ("E. Australia Standard Time", "Australia/Brisbane"),
        ("AUS Eastern Standard Time", "Australia/Sydney"),
        ("West Pacific Standard Time", "Pacific/Port_Moresby"),
        ("New Zealand Standard Time", "Pacific/Auckland"),
        ("UTC+12", "Etc/GMT-12"),
        ("UTC+13", "Etc/GMT-13"),
    ];
    let name = name.trim().trim_matches('"').trim();
    ZONES
        .iter()
        .find(|(windows, _)| windows.eq_ignore_ascii_case(name))
        .map(|(_, iana)| *iana)
}

impl VTimezone {
    /// The UTC offset in force at `wall`: the observance that began last before
    /// it. `None` when that can't be known for certain.
    fn offset_at(&self, wall: DateTime) -> Option<Offset> {
        let lone = match self.observances.as_slice() {
            [only] => only.offset_to,
            _ => None,
        };
        let mut best: Option<(DateTime, Offset)> = None;
        for obs in &self.observances {
            let to = obs.offset_to?;
            match obs.latest_onset(wall) {
                Ok(Some(onset)) => {
                    if best.is_none_or(|(b, _)| onset > b) {
                        best = Some((onset, to));
                    }
                }
                Ok(None) => {}
                Err(()) => return lone,
            }
        }
        best.map(|(_, offset)| offset).or(lone)
    }
}

impl Observance {
    /// The last time this observance began at or before `wall`; `Err` when its
    /// rule is one this reader does not follow.
    fn latest_onset(&self, wall: DateTime) -> Result<Option<DateTime>, ()> {
        let start = self.start.ok_or(())?;
        let mut best = (start <= wall).then_some(start);
        for &rdate in &self.rdates {
            if rdate <= wall && best.is_none_or(|b| rdate > b) {
                best = Some(rdate);
            }
        }
        let Some(rule) = &self.rrule else {
            return Ok(best);
        };
        let rule = YearlyRule::parse(rule, start).ok_or(())?;
        for year in [wall.year().saturating_sub(1), wall.year()] {
            let Some(onset) = rule.onset(year, start) else {
                continue;
            };
            let in_count = rule
                .count
                .is_none_or(|n| i64::from(year) - i64::from(start.year()) < i64::from(n));
            if onset >= start
                && onset <= wall
                && rule.until.is_none_or(|u| onset <= u)
                && in_count
                && best.is_none_or(|b| onset > b)
            {
                best = Some(onset);
            }
        }
        Ok(best)
    }
}

/// A time zone's yearly change: the nth weekday or a day of one month.
struct YearlyRule {
    month: i8,
    /// `(n, weekday)`, n from the start (1…) or the end (-1…) of the month.
    nth: Option<(i8, Weekday)>,
    month_day: i8,
    until: Option<DateTime>,
    count: Option<u32>,
}

impl YearlyRule {
    fn parse(rule: &str, start: DateTime) -> Option<Self> {
        let mut out = Self {
            month: start.month(),
            nth: None,
            month_day: start.day(),
            until: None,
            count: None,
        };
        let mut yearly = false;
        for part in rule.split(';') {
            let (key, value) = part.split_once('=')?;
            let value = value.trim();
            match key.trim().to_ascii_uppercase().as_str() {
                "FREQ" => yearly = value.eq_ignore_ascii_case("YEARLY"),
                "INTERVAL" if value == "1" => {}
                "BYMONTH" => out.month = value.parse().ok().filter(|m| (1..=12).contains(m))?,
                "BYDAY" => {
                    let (n, day) = parse_byday(value)?;
                    if n == 0 || !(-5..=5).contains(&n) {
                        return None;
                    }
                    out.nth = Some((n, day));
                }
                "BYMONTHDAY" => {
                    out.month_day = value
                        .parse()
                        .ok()
                        .filter(|d: &i8| *d != 0 && (-31..=31).contains(d))?
                }
                "UNTIL" => {
                    out.until = parse_datetime(value).map(|(dt, _)| dt).or_else(|| {
                        parse_date(value).map(|d| d.to_datetime(jiff::civil::Time::MAX))
                    });
                }
                "COUNT" => out.count = Some(value.parse().ok()?),
                "WKST" => {}
                _ => return None,
            }
        }
        yearly.then_some(out)
    }

    fn onset(&self, year: i16, start: DateTime) -> Option<DateTime> {
        let first = Date::new(year, self.month, 1).ok()?;
        let date = match self.nth {
            Some((n, weekday)) => first.nth_weekday_of_month(n, weekday).ok()?,
            None if self.month_day > 0 => Date::new(year, self.month, self.month_day).ok()?,
            None => first
                .last_of_month()
                .checked_add(Span::new().days(i64::from(self.month_day) + 1))
                .ok()?,
        };
        Some(date.to_datetime(start.time()))
    }
}

// ---- what the card shows ----------------------------------------------------

/// A piece of text: plain, or a link to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextPart<'a> {
    Text(&'a str),
    Link(&'a str),
}

/// Splits `text` into plain runs and `http(s)://` links.
pub fn text_parts(text: &str) -> Vec<TextPart<'_>> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some((start, end)) = next_url(rest) {
        if start > 0 {
            parts.push(TextPart::Text(&rest[..start]));
        }
        parts.push(TextPart::Link(&rest[start..end]));
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        parts.push(TextPart::Text(rest));
    }
    parts
}

/// The byte range of the first `http://` or `https://` URL in `text`.
fn next_url(text: &str) -> Option<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    loop {
        let rel = lower[from..].find("http")?;
        let start = from + rel;
        let after = &lower[start..];
        let scheme = if after.starts_with("https://") {
            8
        } else if after.starts_with("http://") {
            7
        } else {
            from = start + 4;
            continue;
        };
        let body = start + scheme;
        let mut end = body;
        for (i, c) in text[body..].char_indices() {
            if c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '\\' | '`') {
                break;
            }
            end = body + i + c.len_utf8();
        }
        while end > start + scheme
            && text[..end].ends_with(['.', ',', ';', ':', '!', '?', ')', ']', '}'])
        {
            end -= 1;
        }
        if end > start + scheme {
            return Some((start, end));
        }
        from = start + scheme;
    }
}

/// The host of a URL, lowercase, without user info or port.
fn url_host(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Whether a URL is a video meeting's: Google Meet, Zoom, Teams or Webex.
pub fn is_meeting_url(url: &str) -> bool {
    let Some(host) = url_host(url) else {
        return false;
    };
    let under = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    host == "meet.google.com"
        || under("zoom.us")
        || under("zoom.com")
        || under("zoomgov.com")
        || host == "teams.microsoft.com"
        || host == "teams.live.com"
        || under("webex.com")
}

impl Invite {
    /// Called off: a CANCEL, or an event whose status says so.
    pub fn is_cancelled(&self) -> bool {
        self.method == Method::Cancel || self.status.as_deref() == Some("CANCELLED")
    }

    /// The link to join the meeting, if it has one: from Google's or Microsoft's
    /// own properties, the URL, the location or the description.
    pub fn join_url(&self) -> Option<String> {
        let fields = self
            .conference
            .iter()
            .map(String::as_str)
            .chain(self.url.as_deref())
            .chain(self.location.as_deref())
            .chain(self.description.as_deref());
        for field in fields {
            for part in text_parts(field) {
                if let TextPart::Link(url) = part
                    && is_meeting_url(url)
                {
                    return Some(url.to_string());
                }
            }
        }
        None
    }

    /// The attendee that is one of `mine` (an account's own address and its
    /// aliases), compared whole and without case. One asked to answer comes first.
    pub fn my_attendee(&self, mine: &[String]) -> Option<&Attendee> {
        let is_mine =
            |a: &&Attendee| !a.email.is_empty() && mine.iter().any(|m| same_address(m, &a.email));
        self.attendees
            .iter()
            .filter(is_mine)
            .find(|a| a.rsvp)
            .or_else(|| self.attendees.iter().find(is_mine))
    }

    /// Whether one of `mine` organized it.
    pub fn organized_by(&self, mine: &[String]) -> bool {
        self.organizer
            .as_ref()
            .is_some_and(|o| !o.email.is_empty() && mine.iter().any(|m| same_address(m, &o.email)))
    }

    /// The people invited: every attendee but rooms and equipment.
    pub fn people_count(&self) -> usize {
        self.attendees.iter().filter(|a| !a.resource).count() + self.more_attendees
    }

    /// Whether the card should offer Accept, Maybe and Decline to `mine`.
    pub fn asks(&self, mine: &[String]) -> bool {
        self.method == Method::Request
            && !self.is_cancelled()
            && !self.uid.is_empty()
            && self.organizer.as_ref().is_some_and(|o| !o.email.is_empty())
            && !self.organized_by(mine)
            && self.my_attendee(mine).is_some()
    }

    /// What a REPLY says, from where `mine` reads it: "Ana Lima accepted", "You
    /// declined". `None` for anything but a reply.
    pub fn reply_line(&self, mine: &[String]) -> Option<String> {
        if self.method != Method::Reply {
            return None;
        }
        let who = self.attendees.first()?;
        let name = if !who.email.is_empty() && mine.iter().any(|m| same_address(m, &who.email)) {
            "You".to_string()
        } else {
            who.display().to_string()
        };
        Some(format!("{name} {}", who.partstat.past_tense()))
    }

    /// The zone names a reply's echoed times refer to.
    fn echoed_tzids(&self) -> Vec<&str> {
        let mut out = Vec::new();
        if !matches!(self.start, Some(EventTime::At { .. }))
            && let Some(tz) = self.dtstart_raw.as_ref().and_then(|r| r.tzid.as_deref())
        {
            out.push(tz);
        }
        if let Some(tz) = self.recurrence_id.as_ref().and_then(|r| r.tzid.as_deref()) {
            out.push(tz);
        }
        out
    }
}

/// How the card says when: the main line in the reader's zone, and the
/// organizer's own time when their zone is not the reader's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhenText {
    /// "Tue 9 Dec, 14:00–15:00", "Tue 9 Dec (all day)".
    pub main: String,
    /// "9:00–10:00 New York" (the card puts it in parentheses).
    pub organizer: Option<String>,
}

/// "Tue 9 Dec" or "Tue Dec 9", with the year when it isn't `this_year`.
fn day_label(date: Date, style: TimeStyle, this_year: i16) -> String {
    let weekday = date.strftime("%a");
    let month = date.strftime("%b");
    let year = (date.year() != this_year).then(|| date.year());
    match (style.day_first, year) {
        (true, None) => format!("{weekday} {} {month}", date.day()),
        (true, Some(y)) => format!("{weekday} {} {month} {y}", date.day()),
        (false, None) => format!("{weekday} {month} {}", date.day()),
        (false, Some(y)) => format!("{weekday} {month} {}, {y}", date.day()),
    }
}

/// "14:00–15:00" on one day, or "Tue 9 Dec, 23:00 – Wed 10 Dec, 01:00".
fn range_label(
    start: DateTime,
    end: Option<DateTime>,
    style: TimeStyle,
    this_year: i16,
    with_day: bool,
) -> String {
    let t = |dt: DateTime| {
        // `clock` reads a Zoned; a fixed zone keeps the wall time as it is.
        dt.to_zoned(TimeZone::UTC)
            .map(|z| clock(&z, style.twelve_hour))
            .unwrap_or_default()
    };
    let day = |dt: DateTime| day_label(dt.date(), style, this_year);
    match end {
        Some(end) if end > start && end.date() != start.date() => {
            format!(
                "{}, {} \u{2013} {}, {}",
                day(start),
                t(start),
                day(end),
                t(end)
            )
        }
        Some(end) if end > start && with_day => {
            format!("{}, {}\u{2013}{}", day(start), t(start), t(end))
        }
        Some(end) if end > start => format!("{}\u{2013}{}", t(start), t(end)),
        _ if with_day => format!("{}, {}", day(start), t(start)),
        _ => t(start),
    }
}

/// How the card says when the event is, for a reader whose clock is `now`.
/// `None` when the invitation gives no start.
pub fn when_text(invite: &Invite, now: &Zoned, style: TimeStyle) -> Option<WhenText> {
    let this_year = now.year();
    let local = now.time_zone().clone();
    match invite.start.as_ref()? {
        EventTime::AllDay(first) => {
            let last = match &invite.end {
                Some(EventTime::AllDay(end)) if end > first => end.yesterday().unwrap_or(*first),
                _ => *first,
            };
            let main = if last == *first {
                format!("{} (all day)", day_label(*first, style, this_year))
            } else {
                format!(
                    "{} \u{2013} {} (all day)",
                    day_label(*first, style, this_year),
                    day_label(last, style, this_year)
                )
            };
            Some(WhenText {
                main,
                organizer: None,
            })
        }
        EventTime::At { time, zone } => {
            let end = match &invite.end {
                Some(EventTime::At { time, .. }) => Some(time.clone()),
                _ => None,
            };
            let start_here = time.with_time_zone(local.clone());
            let end_here = end.as_ref().map(|e| e.with_time_zone(local.clone()));
            let main = range_label(
                start_here.datetime(),
                end_here.as_ref().map(Zoned::datetime),
                style,
                this_year,
                true,
            );
            let organizer = zone.as_ref().and_then(|label| {
                if time.offset() == start_here.offset() {
                    return None;
                }
                let same_day = time.date() == start_here.date();
                let range = range_label(
                    time.datetime(),
                    end.as_ref().map(Zoned::datetime),
                    style,
                    this_year,
                    !same_day,
                );
                Some(format!("{range} {label}"))
            });
            Some(WhenText { main, organizer })
        }
        EventTime::Floating(start) => {
            let end = match &invite.end {
                Some(EventTime::Floating(end)) => Some(*end),
                _ => None,
            };
            Some(WhenText {
                main: range_label(*start, end, style, this_year, true),
                organizer: None,
            })
        }
        EventTime::Unresolved { wall, zone } => {
            let end = match &invite.end {
                Some(EventTime::Unresolved { wall, .. }) => Some(*wall),
                _ => None,
            };
            Some(WhenText {
                main: format!(
                    "{} ({zone})",
                    range_label(*wall, end, style, this_year, true)
                ),
                organizer: None,
            })
        }
    }
}

fn weekday_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "Monday",
        Weekday::Tuesday => "Tuesday",
        Weekday::Wednesday => "Wednesday",
        Weekday::Thursday => "Thursday",
        Weekday::Friday => "Friday",
        Weekday::Saturday => "Saturday",
        Weekday::Sunday => "Sunday",
    }
}

fn ordinal_name(n: i8) -> Option<&'static str> {
    Some(match n {
        1 => "first",
        2 => "second",
        3 => "third",
        4 => "fourth",
        5 => "fifth",
        -1 => "last",
        -2 => "second to last",
        _ => return None,
    })
}

/// "Monday", "Monday and Wednesday", "Monday, Wednesday and Friday".
fn join_names(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// A short summary of a repeat rule: "Weekly on Tuesday", "Every 2 weeks on
/// Monday and Wednesday, 10 times", "Monthly on the last Friday". Rules beyond
/// the common forms read "Repeats". `start` is the first occurrence's date.
pub fn repeat_summary(rrule: &str, start: Option<Date>, style: TimeStyle) -> String {
    repeat_summary_checked(rrule, start, style).unwrap_or_else(|| "Repeats".to_string())
}

fn repeat_summary_checked(rrule: &str, start: Option<Date>, style: TimeStyle) -> Option<String> {
    let mut freq = None;
    let mut interval: u32 = 1;
    let mut byday: Vec<(i8, Weekday)> = Vec::new();
    let mut bymonthday: Option<i8> = None;
    let mut bymonth: Option<i8> = None;
    let mut count: Option<u32> = None;
    let mut until: Option<Date> = None;
    for part in rrule.trim().split(';').filter(|p| !p.trim().is_empty()) {
        let (key, value) = part.split_once('=')?;
        let value = value.trim();
        match key.trim().to_ascii_uppercase().as_str() {
            "FREQ" => freq = Some(value.to_ascii_uppercase()),
            "INTERVAL" => interval = value.parse().ok().filter(|n| *n >= 1 && *n <= 1000)?,
            "BYDAY" => {
                for code in value.split(',').take(7) {
                    byday.push(parse_byday(code)?);
                }
            }
            "BYMONTHDAY" if !value.contains(',') => {
                bymonthday = value
                    .parse()
                    .ok()
                    .filter(|d: &i8| *d != 0 && (-31..=31).contains(d));
                bymonthday?;
            }
            "BYMONTH" if !value.contains(',') => {
                bymonth = value.parse().ok().filter(|m: &i8| (1..=12).contains(m));
                bymonth?;
            }
            "COUNT" => count = Some(value.parse().ok().filter(|n| *n >= 1)?),
            "UNTIL" => {
                until = parse_date(value.get(..8)?);
                until?;
            }
            "WKST" => {}
            _ => return None,
        }
    }
    let every = |one: &str, many: &str| {
        if interval == 1 {
            one.to_string()
        } else {
            format!("Every {interval} {many}")
        }
    };
    let plain_days: Option<Vec<Weekday>> =
        byday.iter().map(|&(n, d)| (n == 0).then_some(d)).collect();
    let weekdays = [
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
        Weekday::Friday,
    ];
    let is_workweek =
        |days: &[Weekday]| days.len() == 5 && weekdays.iter().all(|w| days.contains(w));
    let mut text = match freq?.as_str() {
        "DAILY" => {
            if bymonthday.is_some() || bymonth.is_some() {
                return None;
            }
            match plain_days.as_deref() {
                Some([]) => every("Daily", "days"),
                Some(days) if interval == 1 && is_workweek(days) => "Every weekday".to_string(),
                _ => return None,
            }
        }
        "WEEKLY" => {
            if bymonthday.is_some() || bymonth.is_some() {
                return None;
            }
            let mut days = plain_days?;
            if days.is_empty() {
                days.extend(start.map(|d| d.weekday()));
            }
            days.sort_by_key(|d| d.to_monday_zero_offset());
            days.dedup();
            if interval == 1 && is_workweek(&days) {
                "Every weekday".to_string()
            } else if days.is_empty() {
                every("Weekly", "weeks")
            } else {
                let names: Vec<&str> = days.iter().map(|&d| weekday_name(d)).collect();
                format!("{} on {}", every("Weekly", "weeks"), join_names(&names))
            }
        }
        "MONTHLY" => {
            if bymonth.is_some() {
                return None;
            }
            let base = every("Monthly", "months");
            match (byday.as_slice(), bymonthday) {
                ([(n, day)], None) if *n != 0 => {
                    format!("{base} on the {} {}", ordinal_name(*n)?, weekday_name(*day))
                }
                ([], Some(-1)) => format!("{base} on the last day"),
                ([], Some(d)) if d > 0 => format!("{base} on day {d}"),
                ([], None) => match start {
                    Some(s) => format!("{base} on day {}", s.day()),
                    None => base,
                },
                _ => return None,
            }
        }
        "YEARLY" => {
            let base = every("Yearly", "years");
            match (byday.as_slice(), bymonth, bymonthday) {
                ([], None, None) => base,
                ([], Some(m), Some(d)) if d > 0 => {
                    let date = Date::new(2000, m, d).ok()?;
                    let month = date.strftime("%b");
                    if style.day_first {
                        format!("{base} on {d} {month}")
                    } else {
                        format!("{base} on {month} {d}")
                    }
                }
                ([(n, day)], Some(m), None) if *n != 0 => {
                    let month = Date::new(2000, m, 1).ok()?.strftime("%B");
                    format!(
                        "{base} on the {} {} of {month}",
                        ordinal_name(*n)?,
                        weekday_name(*day)
                    )
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    if let Some(n) = count {
        if n == 1 {
            text.push_str(", once");
        } else {
            text.push_str(&format!(", {n} times"));
        }
    } else if let Some(until) = until {
        let month = until.strftime("%b");
        let date = if style.day_first {
            format!("{} {month} {}", until.day(), until.year())
        } else {
            format!("{month} {}, {}", until.day(), until.year())
        };
        text.push_str(&format!(", until {date}"));
    }
    Some(text)
}

// ---- answering --------------------------------------------------------------

/// What answering an invitation sends: the message's subject and text, and the
/// calendar part (`invite.ics`, `METHOD:REPLY`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub subject: String,
    pub text_body: String,
    pub ics: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    #[error("the invitation has no UID, so the organizer could not match an answer to it")]
    NoUid,
    #[error("the invitation names no organizer to answer")]
    NoOrganizer,
    #[error("that address is not invited")]
    NotInvited,
}

/// Appends `line` folded at 75 octets (continuations start with a space, and
/// never split a UTF-8 character), ending in CRLF.
fn push_folded(out: &mut String, line: &str) {
    let mut rest = line;
    let mut limit = 75;
    while rest.len() > limit {
        let mut cut = limit;
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        out.push_str(&rest[..cut]);
        out.push_str("\r\n ");
        rest = &rest[cut..];
        limit = 74;
    }
    out.push_str(rest);
    out.push_str("\r\n");
}

/// A TEXT value escaped: `\`, `;`, `,` and line breaks.
fn escape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A quoted parameter value, with RFC 6868's escapes for `^`, `"` and line breaks.
fn quote_param(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '^' => out.push_str("^^"),
            '"' => out.push_str("^'"),
            '\n' => out.push_str("^n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A property value as echoed: no line breaks.
fn one_line(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).collect()
}

/// `20261209T150000Z`.
fn utc_stamp(at: Timestamp) -> String {
    at.to_zoned(TimeZone::UTC)
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string()
}

/// The iTIP REPLY that tells the organizer `attendee_email` answers `answer`.
pub fn build_reply(
    invite: &Invite,
    attendee_email: &str,
    answer: PartStat,
) -> Result<Reply, ReplyError> {
    build_reply_at(invite, attendee_email, answer, Timestamp::now())
}

/// [`build_reply`] stamped `now`.
pub fn build_reply_at(
    invite: &Invite,
    attendee_email: &str,
    answer: PartStat,
    now: Timestamp,
) -> Result<Reply, ReplyError> {
    if invite.uid.trim().is_empty() {
        return Err(ReplyError::NoUid);
    }
    let organizer = invite
        .organizer
        .as_ref()
        .filter(|o| !o.email.trim().is_empty())
        .ok_or(ReplyError::NoOrganizer)?;
    let me = invite
        .attendees
        .iter()
        .find(|a| !a.email.is_empty() && same_address(&a.email, attendee_email))
        .ok_or(ReplyError::NotInvited)?;

    let mut ics = String::new();
    let mut line = |text: &str| push_folded(&mut ics, text);
    line("BEGIN:VCALENDAR");
    line("PRODID:-//Filament//Filament Mail//EN");
    line("VERSION:2.0");
    line("CALSCALE:GREGORIAN");
    line("METHOD:REPLY");
    let tzids = invite.echoed_tzids();
    for tz in invite
        .timezones
        .iter()
        .filter(|tz| tzids.iter().any(|id| *id == tz.tzid))
    {
        for raw in &tz.raw {
            line(&one_line(raw));
        }
    }
    line("BEGIN:VEVENT");
    line(&format!("UID:{}", escape_text(invite.uid.trim())));
    line(&format!("SEQUENCE:{}", invite.sequence));
    line(&format!("DTSTAMP:{}", utc_stamp(now)));
    match (&invite.start, &invite.dtstart_raw) {
        (Some(EventTime::At { time, .. }), _) => {
            line(&format!("DTSTART:{}", utc_stamp(time.timestamp())));
        }
        (_, Some(raw)) => line(&format!(
            "DTSTART{}:{}",
            one_line(&raw.params),
            one_line(&raw.value)
        )),
        _ => {}
    }
    if let Some(raw) = &invite.recurrence_id {
        line(&format!(
            "RECURRENCE-ID{}:{}",
            one_line(&raw.params),
            one_line(&raw.value)
        ));
    }
    if let Some(summary) = &invite.summary {
        line(&format!("SUMMARY:{}", escape_text(summary)));
    }
    let cn = |name: &Option<String>| {
        name.as_deref()
            .map(|n| format!(";CN={}", quote_param(n)))
            .unwrap_or_default()
    };
    line(&format!(
        "ORGANIZER{}:mailto:{}",
        cn(&organizer.name),
        one_line(organizer.email.trim())
    ));
    line(&format!(
        "ATTENDEE;PARTSTAT={}{}:mailto:{}",
        answer.as_ical(),
        cn(&me.name),
        one_line(me.email.trim())
    ));
    line("END:VEVENT");
    line("END:VCALENDAR");

    let title = invite.summary.as_deref().unwrap_or("Invitation");
    let subject = format!("{}: {}", answer.subject_prefix(), one_line(title));
    let who = me.name.as_deref().unwrap_or(me.email.trim());
    let verb = match answer {
        PartStat::Accepted => "has accepted",
        PartStat::Tentative => "might attend",
        PartStat::Declined => "has declined",
        PartStat::Delegated => "has delegated",
        PartStat::NeedsAction => "has not answered",
    };
    let text_body = format!("{who} {verb} this invitation.\n\n{}", title.trim());
    Ok(Reply {
        subject,
        text_body,
        ics,
    })
}

// ---- answers given ----------------------------------------------------------

/// An answer the person sent to one invitation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAnswer {
    pub account: String,
    pub uid: String,
    /// The occurrence answered, when it was one of a series.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence_id: Option<String>,
    pub answer: PartStat,
    /// The invitation's SEQUENCE when answered: a later one is an update.
    #[serde(default)]
    pub sequence: u32,
    /// When, in seconds since 1970.
    #[serde(default)]
    pub at: i64,
}

impl SavedAnswer {
    fn is_for(&self, account: &str, uid: &str, recurrence_id: Option<&str>) -> bool {
        self.account == account && self.uid == uid && self.recurrence_id.as_deref() == recurrence_id
    }
}

/// The answers given to invitations, kept in the state folder
/// (`invite-answers.toml`), apart from the mail cache.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteAnswers {
    #[serde(default, rename = "answer")]
    answers: Vec<SavedAnswer>,
}

impl InviteAnswers {
    /// `$XDG_STATE_HOME/filamentmail/invite-answers.toml`, else
    /// `~/.local/state/filamentmail/invite-answers.toml`.
    pub fn path() -> PathBuf {
        crate::ui_state::state_dir().map_or_else(
            || PathBuf::from("filamentmail-invite-answers.toml"),
            |dir| dir.join("invite-answers.toml"),
        )
    }

    /// The saved answers, or none when there is no file or it cannot be read.
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }

    /// Writes through a temp file and a rename.
    pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        crate::ui_state::write_atomic(path, &toml::to_string(self)?)
    }

    pub fn get(
        &self,
        account: &str,
        uid: &str,
        recurrence_id: Option<&str>,
    ) -> Option<&SavedAnswer> {
        self.answers
            .iter()
            .find(|a| a.is_for(account, uid, recurrence_id))
    }

    /// Records `answer`, replacing an earlier one to the same invitation. Returns
    /// that earlier one.
    pub fn set(&mut self, answer: SavedAnswer) -> Option<SavedAnswer> {
        let earlier = self.remove(
            &answer.account,
            &answer.uid,
            answer.recurrence_id.as_deref(),
        );
        self.answers.push(answer);
        if self.answers.len() > MAX_SAVED_ANSWERS {
            self.answers.sort_by_key(|a| a.at);
            let extra = self.answers.len() - MAX_SAVED_ANSWERS;
            self.answers.drain(..extra);
        }
        earlier
    }

    /// Forgets the answer to one invitation, returning it.
    pub fn remove(
        &mut self,
        account: &str,
        uid: &str,
        recurrence_id: Option<&str>,
    ) -> Option<SavedAnswer> {
        let at = self
            .answers
            .iter()
            .position(|a| a.is_for(account, uid, recurrence_id))?;
        Some(self.answers.remove(at))
    }

    pub fn len(&self) -> usize {
        self.answers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.answers.is_empty()
    }
}

/// Whether an attachment looks like a calendar part: `text/calendar`,
/// `application/ics`, or an `.ics` file sent with a type that says nothing.
pub fn is_calendar_attachment(mime_type: &str, filename: &str) -> bool {
    let mime = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "text/calendar" | "application/ics" | "text/x-vcalendar" | "application/x-ics" => true,
        "" | "application/octet-stream" | "text/plain" => {
            filename.trim().to_ascii_lowercase().ends_with(".ics")
        }
        _ => false,
    }
}

/// The METHOD a calendar file declares, uppercase, for the `method` parameter
/// RFC 6047 puts on its part's Content-Type. `None` when there is none.
pub fn calendar_method(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_ICS_BYTES {
        return None;
    }
    let lines = unfold(bytes).ok()?;
    let mut depth = 0usize;
    for text in &lines {
        let Some(line) = parse_line(text) else {
            continue;
        };
        match line.name.as_str() {
            "BEGIN" => depth += 1,
            "END" => depth = depth.saturating_sub(1),
            "METHOD" if depth == 1 => {
                let method = line.value.trim().to_ascii_uppercase();
                return (!method.is_empty()
                    && method.len() <= 32
                    && method
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                .then_some(method);
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const H24_EU: TimeStyle = TimeStyle {
        twelve_hour: false,
        day_first: true,
    };
    const H12_US: TimeStyle = TimeStyle {
        twelve_hour: true,
        day_first: false,
    };

    /// Lines joined with CRLF, the way mail carries them.
    fn crlf(lines: &[&str]) -> Vec<u8> {
        let mut out = lines.join("\r\n");
        out.push_str("\r\n");
        out.into_bytes()
    }

    fn zone(name: &str) -> TimeZone {
        jiff::tz::db().get(name).unwrap()
    }

    /// Thursday 3 December 2026, 21:30 in the zone `name`.
    fn now_in(name: &str) -> Zoned {
        jiff::civil::date(2026, 12, 3)
            .at(21, 30, 0, 0)
            .to_zoned(zone(name))
            .unwrap()
    }

    fn google() -> Vec<u8> {
        crlf(&[
            "BEGIN:VCALENDAR",
            "PRODID:-//Google Inc//Google Calendar 70.9054//EN",
            "VERSION:2.0",
            "CALSCALE:GREGORIAN",
            "METHOD:REQUEST",
            "BEGIN:VEVENT",
            "DTSTART:20261209T190000Z",
            "DTEND:20261209T200000Z",
            "DTSTAMP:20261201T120000Z",
            "ORGANIZER;CN=Ana Lima:mailto:ana@example.com",
            "UID:7kukuqrfedlm2f9t0vr42q2gc5@google.com",
            "ATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT=ACCEPTED;RSVP=TRUE",
            " ;CN=Ana Lima;X-NUM-GUESTS=0:mailto:ana@example.com",
            "ATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=",
            " TRUE;CN=jordan@example.org;X-NUM-GUESTS=0:mailto:jordan@example.org",
            "ATTENDEE;CUTYPE=INDIVIDUAL;ROLE=OPT-PARTICIPANT;PARTSTAT=TENTATIVE;RSVP=TRUE",
            " ;CN=Sam Okafor;X-NUM-GUESTS=0:mailto:sam@example.net",
            "X-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij",
            "CREATED:20261201T115900Z",
            "DESCRIPTION:Quarterly numbers\\, then plans.\\n\\nJoin with Google Meet: http",
            " s://meet.google.com/abc-defg-hij\\n\\nLearn more about Meet at: https://suppor",
            " t.google.com/a/users/answer/9282720",
            "LAST-MODIFIED:20261201T120000Z",
            "LOCATION:",
            "SEQUENCE:0",
            "STATUS:CONFIRMED",
            "SUMMARY:Quarterly review",
            "TRANSP:OPAQUE",
            "BEGIN:VALARM",
            "ACTION:DISPLAY",
            "DESCRIPTION:This is an event reminder",
            "TRIGGER:-P0DT0H30M0S",
            "END:VALARM",
            "END:VEVENT",
            "END:VCALENDAR",
        ])
    }

    /// Outlook: a Windows zone name, with its VTIMEZONE.
    fn outlook() -> Vec<u8> {
        crlf(&[
            "BEGIN:VCALENDAR",
            "METHOD:REQUEST",
            "PRODID:Microsoft Exchange Server 2010",
            "VERSION:2.0",
            "BEGIN:VTIMEZONE",
            "TZID:Eastern Standard Time",
            "BEGIN:STANDARD",
            "DTSTART:16010101T020000",
            "TZOFFSETFROM:-0400",
            "TZOFFSETTO:-0500",
            "RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=1SU;BYMONTH=11",
            "END:STANDARD",
            "BEGIN:DAYLIGHT",
            "DTSTART:16010101T020000",
            "TZOFFSETFROM:-0500",
            "TZOFFSETTO:-0400",
            "RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=2SU;BYMONTH=3",
            "END:DAYLIGHT",
            "END:VTIMEZONE",
            "BEGIN:VEVENT",
            "ORGANIZER;CN=\"Rivera, Alex\":mailto:alex@studio.example",
            "ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=Jordan Hale:",
            " mailto:Jordan@Northwind.Example",
            "ATTENDEE;CUTYPE=RESOURCE;ROLE=NON-PARTICIPANT;RSVP=TRUE;CN=Conference Room B:",
            " mailto:room-b@studio.example",
            "DESCRIPTION;LANGUAGE=en-US:Pages attached.\\n\\n_______________\\nMicrosoft Teams",
            "  meeting\\nJoin on your computer: https://teams.microsoft.com/l/meetup-join/19",
            " %3ameeting_abc%40thread.v2/0?context=%7b%7d\\n",
            "UID:040000008200E00074C5B7101A82E00800000000B0CC2B5A",
            "SUMMARY;LANGUAGE=en-US:Design review",
            "DTSTART;TZID=Eastern Standard Time:20261208T103000",
            "DTEND;TZID=Eastern Standard Time:20261208T113000",
            "CLASS:PUBLIC",
            "PRIORITY:5",
            "DTSTAMP:20261124T163000Z",
            "TRANSP:OPAQUE",
            "STATUS:CONFIRMED",
            "SEQUENCE:2",
            "LOCATION;LANGUAGE=en-US:Conference room B",
            "X-MICROSOFT-SKYPETEAMSMEETINGURL:https://teams.microsoft.com/l/meetup-join/1",
            " 9%3ameeting_abc%40thread.v2/0?context=%7b%7d",
            "END:VEVENT",
            "END:VCALENDAR",
        ])
    }

    /// A zone only its own VTIMEZONE knows (Outlook's "Customized Time Zone").
    fn custom_zone(date: &str) -> Vec<u8> {
        let start = format!("DTSTART;TZID=\"Customized Time Zone\":{date}T090000");
        crlf(&[
            "BEGIN:VCALENDAR",
            "METHOD:REQUEST",
            "VERSION:2.0",
            "BEGIN:VTIMEZONE",
            "TZID:Customized Time Zone",
            "BEGIN:STANDARD",
            "DTSTART:16010101T030000",
            "TZOFFSETFROM:+0200",
            "TZOFFSETTO:+0100",
            "RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10",
            "END:STANDARD",
            "BEGIN:DAYLIGHT",
            "DTSTART:16010101T020000",
            "TZOFFSETFROM:+0100",
            "TZOFFSETTO:+0200",
            "RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3",
            "END:DAYLIGHT",
            "END:VTIMEZONE",
            "BEGIN:VEVENT",
            "UID:custom-1",
            "SUMMARY:Standup",
            &start,
            "DURATION:PT30M",
            "ORGANIZER:mailto:lea@example.de",
            "ATTENDEE;RSVP=TRUE:mailto:me@example.org",
            "END:VEVENT",
            "END:VCALENDAR",
        ])
    }

    /// Apple Calendar / Fastmail: an IANA zone with its VTIMEZONE, quoted names,
    /// EMAIL parameters, a weekly repeat.
    fn apple() -> Vec<u8> {
        crlf(&[
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "PRODID:-//Apple Inc.//macOS 15.1//EN",
            "CALSCALE:GREGORIAN",
            "METHOD:REQUEST",
            "BEGIN:VTIMEZONE",
            "TZID:Europe/Berlin",
            "BEGIN:DAYLIGHT",
            "TZOFFSETFROM:+0100",
            "RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU",
            "DTSTART:19810329T020000",
            "TZNAME:CEST",
            "TZOFFSETTO:+0200",
            "END:DAYLIGHT",
            "BEGIN:STANDARD",
            "TZOFFSETFROM:+0200",
            "RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU",
            "DTSTART:19961027T030000",
            "TZNAME:CET",
            "TZOFFSETTO:+0100",
            "END:STANDARD",
            "END:VTIMEZONE",
            "BEGIN:VEVENT",
            "CREATED:20261120T101010Z",
            "UID:3F2504E0-4F89-11D3-9A0C-0305E82C3301",
            "DTEND;TZID=Europe/Berlin:20261208T160000",
            "RRULE:FREQ=WEEKLY;INTERVAL=1;BYDAY=TU;COUNT=6",
            "TRANSP:OPAQUE",
            "SUMMARY:Sprint planning",
            "DTSTART;TZID=Europe/Berlin:20261208T150000",
            "DTSTAMP:20261120T101012Z",
            "LOCATION:Raum 4.12\\, Haus B",
            "SEQUENCE:1",
            "ORGANIZER;CN=\"Müller, Jörg\";EMAIL=joerg@example.de:mailto:joerg@example.de",
            "ATTENDEE;CN=\"Müller, Jörg\";CUTYPE=INDIVIDUAL;EMAIL=joerg@example.de;PARTSTAT=",
            " ACCEPTED;ROLE=CHAIR:mailto:joerg@example.de",
            "ATTENDEE;CN=Jordan;CUTYPE=INDIVIDUAL;EMAIL=jordan+work@example.org;PARTSTAT=",
            " NEEDS-ACTION;ROLE=REQ-PARTICIPANT;RSVP=TRUE:urn:uuid:B6B0D9C5-1111-2222",
            "URL;VALUE=URI:https://example.zoom.us/j/123456789?pwd=abc",
            "END:VEVENT",
            "END:VCALENDAR",
        ])
    }

    fn all_day(start: &str, end: &str) -> Vec<u8> {
        let s = format!("DTSTART;VALUE=DATE:{start}");
        let e = format!("DTEND;VALUE=DATE:{end}");
        crlf(&[
            "BEGIN:VCALENDAR",
            "PRODID:-//Fastmail/2020.5/EN",
            "METHOD:PUBLISH",
            "BEGIN:VEVENT",
            "UID:offsite@fastmail",
            "SUMMARY:Team offsite",
            &s,
            &e,
            "END:VEVENT",
            "END:VCALENDAR",
        ])
    }

    fn method_only(method: &str, extra: &[&str]) -> Vec<u8> {
        let m = format!("METHOD:{method}");
        let mut lines = vec!["BEGIN:VCALENDAR", "VERSION:2.0", &m, "BEGIN:VEVENT"];
        lines.extend_from_slice(extra);
        lines.extend_from_slice(&["END:VEVENT", "END:VCALENDAR"]);
        crlf(&lines)
    }

    fn reply_fixture() -> Vec<u8> {
        method_only(
            "REPLY",
            &[
                "UID:7kukuqrfedlm2f9t0vr42q2gc5@google.com",
                "SEQUENCE:0",
                "DTSTART:20261209T190000Z",
                "ORGANIZER:mailto:jordan@example.org",
                "ATTENDEE;PARTSTAT=ACCEPTED;CN=Ana Lima:mailto:ana@example.com",
                "SUMMARY:Quarterly review",
            ],
        )
    }

    fn cancel_fixture() -> Vec<u8> {
        method_only(
            "CANCEL",
            &[
                "UID:site-walk-1",
                "SEQUENCE:3",
                "STATUS:CANCELLED",
                "DTSTART:20261210T150000Z",
                "SUMMARY:Harbor site walk",
                "ORGANIZER;CN=Priya Shah:mailto:priya@northwind.example",
                "ATTENDEE:mailto:jordan@northwind.example",
            ],
        )
    }

    fn all_fixtures() -> Vec<Vec<u8>> {
        vec![
            google(),
            outlook(),
            custom_zone("20260715"),
            apple(),
            all_day("20261209", "20261210"),
            reply_fixture(),
            cancel_fixture(),
        ]
    }

    #[test]
    fn reads_a_google_invitation() {
        let invite = parse(&google()).unwrap();
        assert_eq!(invite.method, Method::Request);
        assert_eq!(invite.uid, "7kukuqrfedlm2f9t0vr42q2gc5@google.com");
        assert_eq!(invite.summary.as_deref(), Some("Quarterly review"));
        assert_eq!(invite.location, None, "an empty LOCATION is none");
        // The alarm's DESCRIPTION does not replace the event's.
        let description = invite.description.as_deref().unwrap();
        assert!(description.starts_with("Quarterly numbers, then plans.\n\nJoin"));
        assert!(description.contains("https://meet.google.com/abc-defg-hij"));
        let organizer = invite.organizer.as_ref().unwrap();
        assert_eq!(organizer.email, "ana@example.com");
        assert_eq!(organizer.name.as_deref(), Some("Ana Lima"));
        assert_eq!(invite.attendees.len(), 3);
        let me = &invite.attendees[1];
        assert_eq!(me.email, "jordan@example.org");
        assert_eq!(me.partstat, PartStat::NeedsAction);
        assert!(me.rsvp);
        assert_eq!(invite.attendees[2].role, Role::Optional);
        assert_eq!(invite.attendees[2].partstat, PartStat::Tentative);
        let Some(EventTime::At { time, zone }) = &invite.start else {
            panic!("{:?}", invite.start);
        };
        assert_eq!(
            time.timestamp(),
            jiff::civil::date(2026, 12, 9)
                .at(19, 0, 0, 0)
                .to_zoned(TimeZone::UTC)
                .unwrap()
                .timestamp()
        );
        assert_eq!(zone, &None);
        assert_eq!(
            invite.join_url().as_deref(),
            Some("https://meet.google.com/abc-defg-hij")
        );
        assert!(invite.asks(&["jordan@example.org".to_string()]));
        assert!(
            !invite.asks(&["ana@example.com".to_string()]),
            "the organizer"
        );
    }

    #[test]
    fn reads_outlook_with_a_windows_zone() {
        let invite = parse(&outlook()).unwrap();
        assert_eq!(invite.sequence, 2);
        assert_eq!(invite.summary.as_deref(), Some("Design review"));
        assert_eq!(invite.location.as_deref(), Some("Conference room B"));
        let organizer = invite.organizer.as_ref().unwrap();
        assert_eq!(organizer.name.as_deref(), Some("Rivera, Alex"));
        let Some(EventTime::At { time, zone }) = &invite.start else {
            panic!("{:?}", invite.start);
        };
        assert_eq!(time.time_zone().iana_name(), Some("America/New_York"));
        assert_eq!(zone.as_deref(), Some("New York"));
        assert_eq!(
            time.datetime(),
            jiff::civil::date(2026, 12, 8).at(10, 30, 0, 0)
        );
        assert_eq!(time.offset(), Offset::from_hours(-5).unwrap());
        assert!(
            invite
                .join_url()
                .unwrap()
                .starts_with("https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc")
        );
        // The room is listed but is not a person.
        assert_eq!(invite.attendees.len(), 2);
        assert!(invite.attendees[1].resource);
        assert_eq!(invite.people_count(), 1);
    }

    #[test]
    fn a_zone_only_its_vtimezone_knows_resolves_for_the_date() {
        let summer = parse(&custom_zone("20260715")).unwrap();
        let Some(EventTime::At { time, zone }) = &summer.start else {
            panic!("{:?}", summer.start);
        };
        assert_eq!(time.offset(), Offset::from_hours(2).unwrap());
        assert_eq!(zone.as_deref(), Some("Customized Time Zone"));
        let Some(EventTime::At { time: end, .. }) = &summer.end else {
            panic!("{:?}", summer.end);
        };
        assert_eq!(
            end.datetime(),
            jiff::civil::date(2026, 7, 15).at(9, 30, 0, 0)
        );

        let winter = parse(&custom_zone("20261215")).unwrap();
        let Some(EventTime::At { time, .. }) = &winter.start else {
            panic!("{:?}", winter.start);
        };
        assert_eq!(time.offset(), Offset::from_hours(1).unwrap());
        // The clocks go forward on 29 March 2026 at 02:00; 09:00 is after.
        let change = parse(&custom_zone("20260329")).unwrap();
        let Some(EventTime::At { time, .. }) = &change.start else {
            panic!("{:?}", change.start);
        };
        assert_eq!(time.offset(), Offset::from_hours(2).unwrap());
    }

    #[test]
    fn an_unknown_zone_without_rules_keeps_its_wall_time() {
        let ics = method_only(
            "REQUEST",
            &[
                "UID:x",
                "DTSTART;TZID=\"(UTC+01:00) Amsterdam, Berlin, Bern, Rome\":20261209T140000",
                "DTEND;TZID=\"(UTC+01:00) Amsterdam, Berlin, Bern, Rome\":20261209T150000",
            ],
        );
        let invite = parse(&ics).unwrap();
        assert_eq!(
            invite.start,
            Some(EventTime::Unresolved {
                wall: jiff::civil::date(2026, 12, 9).at(14, 0, 0, 0),
                zone: "Amsterdam".to_string(),
            })
        );
        let when = when_text(&invite, &now_in("America/New_York"), H24_EU).unwrap();
        assert_eq!(when.main, "Wed 9 Dec, 14:00\u{2013}15:00 (Amsterdam)");
        assert_eq!(when.organizer, None);
        // Two observances whose rules this reader does not follow: no guess.
        let ics = crlf(&[
            "BEGIN:VCALENDAR",
            "BEGIN:VTIMEZONE",
            "TZID:Odd",
            "BEGIN:STANDARD",
            "DTSTART:20000101T000000",
            "TZOFFSETTO:+0100",
            "RRULE:FREQ=YEARLY;BYMONTH=10;BYSETPOS=-1;BYDAY=SU",
            "END:STANDARD",
            "BEGIN:DAYLIGHT",
            "DTSTART:20000101T000000",
            "TZOFFSETTO:+0200",
            "RRULE:FREQ=YEARLY;BYMONTH=3;BYSETPOS=-1;BYDAY=SU",
            "END:DAYLIGHT",
            "END:VTIMEZONE",
            "BEGIN:VEVENT",
            "UID:y",
            "DTSTART;TZID=Odd:20261209T140000",
            "END:VEVENT",
            "END:VCALENDAR",
        ]);
        assert!(matches!(
            parse(&ics).unwrap().start,
            Some(EventTime::Unresolved { .. })
        ));
    }

    #[test]
    fn reads_apple_names_emails_and_repeats() {
        let invite = parse(&apple()).unwrap();
        assert_eq!(invite.location.as_deref(), Some("Raum 4.12, Haus B"));
        let organizer = invite.organizer.as_ref().unwrap();
        assert_eq!(organizer.name.as_deref(), Some("Müller, Jörg"));
        assert_eq!(organizer.email, "joerg@example.de");
        // Not a mailto: the EMAIL parameter gives the address.
        assert_eq!(invite.attendees[1].email, "jordan+work@example.org");
        assert_eq!(invite.attendees[0].role, Role::Chair);
        let Some(EventTime::At { time, zone }) = &invite.start else {
            panic!("{:?}", invite.start);
        };
        assert_eq!(time.time_zone().iana_name(), Some("Europe/Berlin"));
        assert_eq!(zone.as_deref(), Some("Berlin"));
        assert_eq!(
            repeat_summary(invite.rrule.as_deref().unwrap(), Some(time.date()), H24_EU),
            "Weekly on Tuesday, 6 times"
        );
        assert_eq!(
            invite.join_url().as_deref(),
            Some("https://example.zoom.us/j/123456789?pwd=abc")
        );
        // The +work address is only "mine" when it is set up itself.
        assert!(
            invite
                .my_attendee(&["jordan@example.org".to_string()])
                .is_none()
        );
        assert!(
            invite
                .my_attendee(&["Jordan+Work@Example.org".to_string()])
                .is_some()
        );
    }

    #[test]
    fn when_reads_in_the_local_zone_with_the_organizers_beside_it() {
        let ny = now_in("America/New_York");
        // Berlin 15:00–16:00 is New York 09:00–10:00.
        let invite = parse(&apple()).unwrap();
        let when = when_text(&invite, &ny, H24_EU).unwrap();
        assert_eq!(when.main, "Tue 8 Dec, 09:00\u{2013}10:00");
        assert_eq!(when.organizer.as_deref(), Some("15:00\u{2013}16:00 Berlin"));
        let us = when_text(&invite, &ny, H12_US).unwrap();
        assert_eq!(us.main, "Tue Dec 8, 9:00 AM\u{2013}10:00 AM");
        assert_eq!(
            us.organizer.as_deref(),
            Some("3:00 PM\u{2013}4:00 PM Berlin")
        );

        // Same zone as the reader: no second time.
        let invite = parse(&outlook()).unwrap();
        let when = when_text(&invite, &ny, H24_EU).unwrap();
        assert_eq!(when.main, "Tue 8 Dec, 10:30\u{2013}11:30");
        assert_eq!(when.organizer, None);
        // From Tokyo it is the next day; the organizer's day is named.
        let tokyo = now_in("Asia/Tokyo");
        let when = when_text(&invite, &tokyo, H24_EU).unwrap();
        assert_eq!(when.main, "Wed 9 Dec, 00:30\u{2013}01:30");
        assert_eq!(
            when.organizer.as_deref(),
            Some("Tue 8 Dec, 10:30\u{2013}11:30 New York")
        );

        // UTC times read locally, without "UTC" beside them.
        let invite = parse(&google()).unwrap();
        let when = when_text(&invite, &ny, H24_EU).unwrap();
        assert_eq!(when.main, "Wed 9 Dec, 14:00\u{2013}15:00");
        assert_eq!(when.organizer, None);
    }

    #[test]
    fn all_day_and_multi_day_events() {
        let ny = now_in("America/New_York");
        let one = parse(&all_day("20261209", "20261210")).unwrap();
        assert_eq!(one.method, Method::Publish);
        assert!(!one.asks(&["me@example.org".to_string()]));
        assert_eq!(
            when_text(&one, &ny, H24_EU).unwrap().main,
            "Wed 9 Dec (all day)"
        );
        let three = parse(&all_day("20261209", "20261212")).unwrap();
        assert_eq!(
            when_text(&three, &ny, H24_EU).unwrap().main,
            "Wed 9 Dec \u{2013} Fri 11 Dec (all day)"
        );
        assert_eq!(
            when_text(&three, &ny, H12_US).unwrap().main,
            "Wed Dec 9 \u{2013} Fri Dec 11 (all day)"
        );
        // Without DTEND an all-day event is one day; next year shows its year.
        let ics = method_only("PUBLISH", &["UID:z", "DTSTART;VALUE=DATE:20270105"]);
        let next_year = parse(&ics).unwrap();
        assert_eq!(
            next_year.end,
            Some(EventTime::AllDay(jiff::civil::date(2027, 1, 6)))
        );
        assert_eq!(
            when_text(&next_year, &ny, H24_EU).unwrap().main,
            "Tue 5 Jan 2027 (all day)"
        );
        // A timed event across midnight names both days.
        let ics = method_only(
            "REQUEST",
            &[
                "UID:late",
                "DTSTART;TZID=America/New_York:20261211T220000",
                "DTEND;TZID=America/New_York:20261212T013000",
            ],
        );
        let late = parse(&ics).unwrap();
        assert_eq!(
            when_text(&late, &ny, H24_EU).unwrap().main,
            "Fri 11 Dec, 22:00 \u{2013} Sat 12 Dec, 01:30"
        );
        // Floating times are the same wall time anywhere.
        let ics = method_only(
            "PUBLISH",
            &["UID:f", "DTSTART:20261209T080000", "DURATION:PT1H30M"],
        );
        let floating = parse(&ics).unwrap();
        assert_eq!(
            when_text(&floating, &now_in("Asia/Tokyo"), H24_EU)
                .unwrap()
                .main,
            "Wed 9 Dec, 08:00\u{2013}09:30"
        );
    }

    #[test]
    fn folded_and_escaped_lines() {
        // "Café ☕" folded in the middle of é's two bytes and of the cup's three.
        let mut ics = b"BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:fold\r\n".to_vec();
        ics.extend_from_slice(
            b"SUMMARY:Caf\xc3\r\n \xa9 \xe2\x98\r\n \x95 \\, \\; \\\\ \\n end\r\n",
        );
        ics.extend_from_slice(b"LOCATION:Room\r\n\t12\r\n");
        ics.extend_from_slice(b"END:VEVENT\r\nEND:VCALENDAR\r\n");
        let invite = parse(&ics).unwrap();
        assert_eq!(invite.summary.as_deref(), Some("Café ☕ , ; \\ \n end"));
        assert_eq!(invite.location.as_deref(), Some("Room12"));
        // LF-only line ends and lowercase names read the same.
        let lf = String::from_utf8(outlook()).unwrap().replace("\r\n", "\n");
        let lower = lf.replace("SUMMARY;LANGUAGE=en-US:", "summary;language=en-US:");
        assert_eq!(
            parse(lower.as_bytes()).unwrap().summary.as_deref(),
            Some("Design review")
        );
        // RFC 6868 escapes in a parameter.
        let ics = method_only(
            "REQUEST",
            &["UID:c", "ORGANIZER;CN=\"Ana ^'Lee^' ^^\":mailto:a@x.org"],
        );
        assert_eq!(
            parse(&ics).unwrap().organizer.unwrap().name.as_deref(),
            Some("Ana \"Lee\" ^")
        );
    }

    #[test]
    fn methods_reply_and_cancel() {
        let mine = vec!["jordan@example.org".to_string()];
        let reply = parse(&reply_fixture()).unwrap();
        assert_eq!(reply.method, Method::Reply);
        assert_eq!(
            reply.reply_line(&mine).as_deref(),
            Some("Ana Lima accepted")
        );
        assert!(!reply.asks(&mine));
        assert_eq!(
            reply
                .reply_line(&["ANA@example.com".to_string()])
                .as_deref(),
            Some("You accepted")
        );
        let cancel = parse(&cancel_fixture()).unwrap();
        assert_eq!(cancel.method, Method::Cancel);
        assert!(cancel.is_cancelled());
        assert!(!cancel.asks(&["jordan@northwind.example".to_string()]));
        assert_eq!(cancel.reply_line(&mine), None);
        // A REQUEST whose status says cancelled does not ask either.
        let ics = String::from_utf8(google())
            .unwrap()
            .replace("STATUS:CONFIRMED", "STATUS:CANCELLED");
        let called_off = parse(ics.as_bytes()).unwrap();
        assert!(called_off.is_cancelled());
        assert!(!called_off.asks(&mine));
        let other = parse(&method_only("COUNTER", &["UID:q"])).unwrap();
        assert_eq!(other.method, Method::Other("COUNTER".to_string()));
    }

    #[test]
    fn repeat_summaries() {
        let s = |rule: &str| repeat_summary(rule, Some(jiff::civil::date(2026, 12, 8)), H24_EU);
        assert_eq!(s("FREQ=DAILY"), "Daily");
        assert_eq!(s("FREQ=DAILY;INTERVAL=3"), "Every 3 days");
        assert_eq!(s("FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR"), "Every weekday");
        assert_eq!(s("FREQ=WEEKLY"), "Weekly on Tuesday");
        assert_eq!(
            s("FREQ=WEEKLY;BYDAY=WE,MO"),
            "Weekly on Monday and Wednesday"
        );
        assert_eq!(
            s("FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE,FR;WKST=SU"),
            "Every 2 weeks on Monday, Wednesday and Friday"
        );
        assert_eq!(s("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"), "Every weekday");
        assert_eq!(s("FREQ=MONTHLY;BYDAY=2TU"), "Monthly on the second Tuesday");
        assert_eq!(
            s("FREQ=MONTHLY;BYDAY=-1FR;COUNT=3"),
            "Monthly on the last Friday, 3 times"
        );
        assert_eq!(s("FREQ=MONTHLY;BYMONTHDAY=15"), "Monthly on day 15");
        assert_eq!(s("FREQ=MONTHLY;BYMONTHDAY=-1"), "Monthly on the last day");
        assert_eq!(s("FREQ=MONTHLY"), "Monthly on day 8");
        assert_eq!(s("FREQ=YEARLY"), "Yearly");
        assert_eq!(s("FREQ=YEARLY;BYMONTH=12;BYMONTHDAY=8"), "Yearly on 8 Dec");
        assert_eq!(
            s("FREQ=YEARLY;BYMONTH=11;BYDAY=4TH"),
            "Yearly on the fourth Thursday of November"
        );
        assert_eq!(
            s("FREQ=WEEKLY;BYDAY=TU;UNTIL=20270302T235959Z"),
            "Weekly on Tuesday, until 2 Mar 2027"
        );
        assert_eq!(
            repeat_summary("FREQ=WEEKLY;BYDAY=TU;UNTIL=20270302", None, H12_US),
            "Weekly on Tuesday, until Mar 2, 2027"
        );
        assert_eq!(s("FREQ=WEEKLY;COUNT=1"), "Weekly on Tuesday, once");
        // Beyond the common forms: no guessing.
        assert_eq!(s("FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1"), "Repeats");
        assert_eq!(s("FREQ=HOURLY"), "Repeats");
        assert_eq!(s("FREQ=MONTHLY;BYMONTHDAY=1,15"), "Repeats");
        assert_eq!(s("FREQ=WEEKLY;BYDAY=1MO"), "Repeats");
        assert_eq!(s("garbage"), "Repeats");
        assert_eq!(s(""), "Repeats");
    }

    #[test]
    fn windows_zone_names_map_to_iana_zones() {
        assert_eq!(
            windows_zone("Eastern Standard Time"),
            Some("America/New_York")
        );
        assert_eq!(
            windows_zone("w. europe standard time"),
            Some("Europe/Berlin")
        );
        assert_eq!(
            windows_zone("\"India Standard Time\""),
            Some("Asia/Kolkata")
        );
        assert_eq!(windows_zone("Nowhere Standard Time"), None);
        for name in [
            "Pacific Standard Time",
            "GMT Standard Time",
            "Tokyo Standard Time",
            "AUS Eastern Standard Time",
            "FLE Standard Time",
            "UTC",
            "UTC+12",
            "Argentina Standard Time",
            "US Eastern Standard Time",
            "Myanmar Standard Time",
        ] {
            let iana = windows_zone(name).unwrap();
            assert!(jiff::tz::db().get(iana).is_ok(), "{name} → {iana}");
        }
        let berlin = |date: &str| {
            let start = format!("DTSTART;TZID=W. Europe Standard Time:{date}T100000");
            let ics = method_only("REQUEST", &["UID:w", &start]);
            match parse(&ics).unwrap().start {
                Some(EventTime::At { time, zone }) => (time.offset(), zone),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            berlin("20260701"),
            (Offset::from_hours(2).unwrap(), Some("Berlin".to_string()))
        );
        assert_eq!(berlin("20261201").0, Offset::from_hours(1).unwrap());
        // A Mozilla-style path in front of an IANA name.
        let ics = method_only(
            "REQUEST",
            &[
                "UID:m",
                "DTSTART;TZID=/mozilla.org/20070129_1/Asia/Tokyo:20261209T100000",
            ],
        );
        let Some(EventTime::At { zone, .. }) = parse(&ics).unwrap().start else {
            panic!();
        };
        assert_eq!(zone.as_deref(), Some("Tokyo"));
    }

    #[test]
    fn attendee_matching_takes_aliases_without_case() {
        let invite = parse(&outlook()).unwrap();
        let mine = vec![
            "jordan@outlook.example".to_string(),
            "jordan@northwind.example".to_string(),
        ];
        let me = invite.my_attendee(&mine).unwrap();
        assert_eq!(me.email, "Jordan@Northwind.Example");
        assert!(invite.asks(&mine));
        assert!(
            invite
                .my_attendee(&["jordan@northwind.example.com".to_string()])
                .is_none()
        );
        assert!(invite.my_attendee(&[]).is_none());
        // Invited twice: the address asked to answer is the one used.
        let ics = method_only(
            "REQUEST",
            &[
                "UID:two",
                "ORGANIZER:mailto:o@x.org",
                "ATTENDEE;RSVP=FALSE:mailto:me@x.org",
                "ATTENDEE;RSVP=TRUE:mailto:alias@x.org",
            ],
        );
        let twice = parse(&ics).unwrap();
        let both = vec!["me@x.org".to_string(), "ALIAS@x.org".to_string()];
        assert_eq!(twice.my_attendee(&both).unwrap().email, "alias@x.org");
    }

    fn physical_lines(ics: &str) -> Vec<&str> {
        assert!(ics.ends_with("\r\n"));
        let body = &ics[..ics.len() - 2];
        assert!(
            !body.replace("\r\n", "").contains(['\r', '\n']),
            "only CRLF line ends"
        );
        body.split("\r\n").collect()
    }

    #[test]
    fn a_reply_echoes_the_invitation_with_one_attendee() {
        let invite = parse(&outlook()).unwrap();
        let stamp = jiff::civil::date(2026, 12, 1)
            .at(0, 0, 0, 0)
            .to_zoned(TimeZone::UTC)
            .unwrap()
            .timestamp();
        let reply = build_reply_at(
            &invite,
            "jordan@northwind.example",
            PartStat::Accepted,
            stamp,
        )
        .unwrap();
        assert_eq!(reply.subject, "Accepted: Design review");
        assert!(
            reply
                .text_body
                .starts_with("Jordan Hale has accepted this invitation.")
        );
        for line in physical_lines(&reply.ics) {
            assert!(line.len() <= 75, "{line:?} is {} octets", line.len());
        }
        let ics = &reply.ics;
        assert!(ics.contains("\r\nMETHOD:REPLY\r\n"));
        assert!(ics.contains("\r\nPRODID:-//Filament//Filament Mail//EN\r\n"));
        assert!(ics.contains("\r\nUID:040000008200E00074C5B7101A82E00800000000B0CC2B5A\r\n"));
        assert!(ics.contains("\r\nSEQUENCE:2\r\n"));
        assert!(ics.contains("\r\nDTSTAMP:20261201T000000Z\r\n"));
        // 10:30 in New York is 15:30 UTC.
        assert!(ics.contains("\r\nDTSTART:20261208T153000Z\r\n"));
        assert!(ics.contains("\r\nORGANIZER;CN=\"Rivera, Alex\":mailto:alex@studio.example\r\n"));
        assert_eq!(ics.matches("ATTENDEE").count(), 1);
        let unfolded = ics.replace("\r\n ", "");
        assert!(
            unfolded.contains(
                "\r\nATTENDEE;PARTSTAT=ACCEPTED;CN=\"Jordan Hale\":mailto:Jordan@Northwind.Example\r\n"
            ),
            "{unfolded}"
        );
        assert!(!ics.contains("VTIMEZONE"), "UTC times need no zone");

        // It reads back as an answer.
        let back = parse(ics.as_bytes()).unwrap();
        assert_eq!(back.method, Method::Reply);
        assert_eq!(back.uid, invite.uid);
        assert_eq!(back.sequence, 2);
        assert_eq!(back.attendees.len(), 1);
        assert_eq!(back.attendees[0].partstat, PartStat::Accepted);
        let Some(EventTime::At { time, .. }) = &invite.start else {
            panic!();
        };
        let Some(EventTime::At { time: echoed, .. }) = &back.start else {
            panic!();
        };
        assert_eq!(echoed.timestamp(), time.timestamp());
        assert_eq!(calendar_method(ics.as_bytes()).as_deref(), Some("REPLY"));

        let maybe = build_reply_at(
            &invite,
            "jordan@northwind.example",
            PartStat::Tentative,
            stamp,
        )
        .unwrap();
        assert_eq!(maybe.subject, "Tentative: Design review");
        assert!(maybe.ics.contains("PARTSTAT=TENTATIVE"));
        let no = build_reply_at(
            &invite,
            "JORDAN@northwind.example",
            PartStat::Declined,
            stamp,
        )
        .unwrap();
        assert_eq!(no.subject, "Declined: Design review");
    }

    #[test]
    fn a_reply_escapes_folds_and_keeps_an_occurrence() {
        let summary = format!("Q4: plan, budget; café \\ {}", "é☕".repeat(30));
        let escaped = summary
            .replace('\\', "\\\\")
            .replace(',', "\\,")
            .replace(';', "\\;");
        let summary_line = format!("SUMMARY:{escaped}");
        let ics = method_only(
            "REQUEST",
            &[
                "UID:series-9",
                "SEQUENCE:4",
                "DTSTART;TZID=Odd/Zone:20261208T090000",
                "RECURRENCE-ID;TZID=Odd/Zone:20261215T090000",
                &summary_line,
                "ORGANIZER:mailto:o@x.org",
                "ATTENDEE;CN=Jo:mailto:me@x.org",
            ],
        );
        let invite = parse(&ics).unwrap();
        assert_eq!(invite.summary.as_deref(), Some(summary.as_str()));
        let reply = build_reply_at(
            &invite,
            "me@x.org",
            PartStat::Declined,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        for line in physical_lines(&reply.ics) {
            assert!(line.len() <= 75, "{line:?}");
        }
        assert!(
            reply
                .ics
                .contains("\r\nDTSTART;TZID=Odd/Zone:20261208T090000\r\n")
        );
        assert!(
            reply
                .ics
                .contains("\r\nRECURRENCE-ID;TZID=Odd/Zone:20261215T090000\r\n")
        );
        let back = parse(reply.ics.as_bytes()).unwrap();
        assert_eq!(back.summary.as_deref(), Some(summary.as_str()));
        assert_eq!(back.recurrence_id.unwrap().value, "20261215T090000");
        assert_eq!(back.sequence, 4);
        assert!(
            reply
                .subject
                .starts_with("Declined: Q4: plan, budget; café")
        );

        // A zone only the VTIMEZONE knows: the time goes back in UTC.
        let custom = parse(&custom_zone("20261215")).unwrap();
        let reply = build_reply_at(
            &custom,
            "me@example.org",
            PartStat::Accepted,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        assert!(reply.ics.contains("DTSTART:20261215T080000Z"));

        // What can't be answered says so.
        let mut no_uid = invite.clone();
        no_uid.uid.clear();
        assert_eq!(
            build_reply(&no_uid, "me@x.org", PartStat::Accepted),
            Err(ReplyError::NoUid)
        );
        let mut no_organizer = invite.clone();
        no_organizer.organizer = None;
        assert_eq!(
            build_reply(&no_organizer, "me@x.org", PartStat::Accepted),
            Err(ReplyError::NoOrganizer)
        );
        assert_eq!(
            build_reply(&invite, "someone@else.org", PartStat::Accepted),
            Err(ReplyError::NotInvited)
        );
    }

    #[test]
    fn folding_never_splits_a_character() {
        for prefix in 0..8 {
            let line = format!("SUMMARY:{}{}", "x".repeat(prefix), "☕é".repeat(60));
            let mut out = String::new();
            push_folded(&mut out, &line);
            let lines = physical_lines(&out);
            assert!(lines.iter().all(|l| l.len() <= 75));
            assert!(lines[1..].iter().all(|l| l.starts_with(' ')));
            let unfolded: String = lines
                .iter()
                .enumerate()
                .map(|(i, l)| if i == 0 { *l } else { &l[1..] })
                .collect();
            assert_eq!(unfolded, line);
        }
    }

    #[test]
    fn links_and_meeting_urls() {
        assert_eq!(
            text_parts("Room B, or https://meet.google.com/abc-defg-hij."),
            vec![
                TextPart::Text("Room B, or "),
                TextPart::Link("https://meet.google.com/abc-defg-hij"),
                TextPart::Text("."),
            ]
        );
        assert_eq!(
            text_parts("<https://x.org/a>"),
            vec![
                TextPart::Text("<"),
                TextPart::Link("https://x.org/a"),
                TextPart::Text(">"),
            ]
        );
        assert_eq!(
            text_parts("http and https:// alone"),
            vec![TextPart::Text("http and https:// alone")]
        );
        assert!(is_meeting_url("https://us02web.zoom.us/j/123"));
        assert!(is_meeting_url(
            "https://teams.microsoft.com/l/meetup-join/x"
        ));
        assert!(is_meeting_url("https://acme.webex.com/meet/jo"));
        assert!(is_meeting_url("HTTPS://MEET.GOOGLE.COM/abc"));
        assert!(!is_meeting_url("https://meet.google.com.evil.example/abc"));
        assert!(!is_meeting_url("https://meet.google.com@evil.example/abc"));
        assert!(!is_meeting_url("https://notzoom.us/j/1"));
        assert!(!is_meeting_url("https://example.org"));
    }

    #[test]
    fn calendar_attachments_are_recognised() {
        assert!(is_calendar_attachment("text/calendar", "attachment.bin"));
        assert!(is_calendar_attachment("TEXT/CALENDAR; method=REQUEST", ""));
        assert!(is_calendar_attachment("application/ics", "invite.ics"));
        assert!(is_calendar_attachment(
            "application/octet-stream",
            "Invite.ICS"
        ));
        assert!(!is_calendar_attachment("application/pdf", "invite.ics"));
        assert!(!is_calendar_attachment(
            "application/octet-stream",
            "notes.txt"
        ));
        assert_eq!(calendar_method(&google()).as_deref(), Some("REQUEST"));
        assert_eq!(
            calendar_method(&all_day("20261209", "20261210")).as_deref(),
            Some("PUBLISH")
        );
        assert_eq!(
            calendar_method(b"BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"),
            None
        );
        assert_eq!(
            calendar_method(b"BEGIN:VCALENDAR\r\nMETHOD:RE PLY\r\n"),
            None
        );
    }

    #[test]
    fn garbage_is_refused_without_panicking() {
        assert_eq!(parse(b"").unwrap_err(), InviteError::NoEvent);
        assert_eq!(parse(b"hello world").unwrap_err(), InviteError::NoEvent);
        assert_eq!(
            parse(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nEND:VEVENT\r\n").unwrap_err(),
            InviteError::NoEvent
        );
        let huge = vec![b'A'; MAX_ICS_BYTES + 1];
        assert_eq!(parse(&huge).unwrap_err(), InviteError::TooLarge);
        let many = "X:1\n".repeat(MAX_LINES + 1);
        assert_eq!(
            parse(many.as_bytes()).unwrap_err(),
            InviteError::TooManyLines
        );
        // Bad dates, offsets and nesting read as missing, not as errors.
        let ics = method_only(
            "REQUEST",
            &[
                "UID:bad",
                "DTSTART;TZID=Europe/Berlin:20261399T250000",
                "DTEND:2026",
                "SEQUENCE:-4",
                "DURATION:P-1D",
                "ATTENDEE;CN=\"unterminated:mailto:x@y.z",
                "ORGANIZER;;;=:",
                "BEGIN:VEVENT",
                "BEGIN:VEVENT",
                "SUMMARY:nested",
            ],
        );
        let invite = parse(&ics).unwrap();
        assert_eq!(invite.start, None);
        assert_eq!(invite.end, None);
        assert_eq!(invite.sequence, 0);
        assert!(invite.attendees.is_empty());
        assert_eq!(invite.summary, None, "a nested VEVENT is not the first one");
        assert!(when_text(&invite, &now_in("America/New_York"), H24_EU).is_none());
    }

    /// A small deterministic generator for garbling the samples.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
    }

    #[test]
    fn truncated_and_garbled_samples_never_panic() {
        let ny = now_in("America/New_York");
        let exercise = |bytes: &[u8]| {
            let _ = calendar_method(bytes);
            if let Ok(invite) = parse(bytes) {
                let _ = when_text(&invite, &ny, H24_EU);
                let _ = invite.join_url();
                let _ = invite.reply_line(&["jordan@example.org".to_string()]);
                if let Some(rule) = &invite.rrule {
                    let _ = repeat_summary(rule, None, H12_US);
                }
                for a in &invite.attendees {
                    let _ = build_reply(&invite, &a.email, PartStat::Accepted);
                }
            }
        };
        let mut rng = Lcg(0x5eed);
        for sample in all_fixtures() {
            for cut in (0..sample.len()).step_by(3) {
                exercise(&sample[..cut]);
            }
            for _ in 0..300 {
                let mut garbled = sample.clone();
                for _ in 0..(1 + rng.next() % 12) {
                    if garbled.is_empty() {
                        break;
                    }
                    let at = (rng.next() as usize) % garbled.len();
                    match rng.next() % 5 {
                        0 => garbled[at] = rng.next() as u8,
                        1 => {
                            garbled.remove(at);
                        }
                        2 => garbled.insert(at, b"\r\n ;:=\",\\^"[(rng.next() % 10) as usize]),
                        3 => {
                            let end = (at + 1 + (rng.next() as usize) % 40).min(garbled.len());
                            let chunk = garbled[at..end].to_vec();
                            garbled.splice(at..at, chunk);
                        }
                        _ => garbled[at] = 0xff,
                    }
                }
                exercise(&garbled);
            }
        }
    }

    #[test]
    fn answers_are_kept_per_account_and_invitation() {
        let dir = std::env::temp_dir().join(format!(
            "filamentmail-invite-answers-{}",
            std::process::id()
        ));
        let path = dir.join("state/invite-answers.toml");
        let mut answers = InviteAnswers::load_from(&path);
        assert!(answers.is_empty());
        let given = |account: &str, uid: &str, answer| SavedAnswer {
            account: account.to_string(),
            uid: uid.to_string(),
            recurrence_id: None,
            answer,
            sequence: 2,
            at: 1,
        };
        assert_eq!(answers.set(given("mail", "u1", PartStat::Accepted)), None);
        answers.set(given("gmail", "u1", PartStat::Declined));
        let earlier = answers
            .set(given("mail", "u1", PartStat::Tentative))
            .unwrap();
        assert_eq!(earlier.answer, PartStat::Accepted);
        assert_eq!(answers.len(), 2);
        answers.save_to(&path).unwrap();
        let back = InviteAnswers::load_from(&path);
        assert_eq!(back, answers);
        assert_eq!(
            back.get("mail", "u1", None).unwrap().answer,
            PartStat::Tentative
        );
        assert_eq!(
            back.get("gmail", "u1", None).unwrap().answer,
            PartStat::Declined
        );
        assert!(back.get("mail", "u1", Some("20261215T090000")).is_none());
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("answer = \"TENTATIVE\""), "{raw}");
        // A file that can't be read is no answers, not an error.
        std::fs::write(&path, "answer = 3").unwrap();
        assert!(InviteAnswers::load_from(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
